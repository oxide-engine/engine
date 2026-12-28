//! Spout (<https://spout.zeal.co>, BSD 2-clause): textures shared between
//! programs on the same Windows machine.
//!
//! This is the Spout 2 protocol written in Rust with the `windows` crate,
//! without the C++ SDK:
//!
//! - `SpoutSenderNames`: a shared memory of 64 slots of 256 bytes, one
//!   sender name per slot (ANSI, the list ends at the first empty slot),
//!   guarded by the mutex `SpoutSenderNames_mutex`;
//! - one shared memory per sender, named like it: 280 bytes with the
//!   shared texture handle (32 bits), width, height, DXGI format, usage, the
//!   path of the sending program and a partner id;
//! - `ActiveSenderName`: the sender receivers take when given no name;
//! - `<name>_SpoutAccessMutex` around every write and read of the texture,
//!   `<name>_Count_Semaphore` to count frames;
//! - the texture itself: a D3D11 BGRA8 texture created with the legacy
//!   `D3D11_RESOURCE_MISC_SHARED` flag, opened by receivers with
//!   `OpenSharedResource`.
//!
//! The engine renders with wgpu, so the picture reaches Spout through the
//! CPU: the output's picture is read back from the GPU (Bevy's `Readback`)
//! and uploaded into the shared texture by a D3D11 device of our own, on a
//! thread. A Spout input does the same in reverse. See "Phase 4 decisions"
//! in `docs/live.md` for why and what it costs.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::mpsc::{Receiver as Inbox, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bevy::asset::RenderAssetUsages;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, INVALID_HANDLE_VALUE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_RESOURCE_MISC_SHARED, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIResource;
use windows::Win32::System::Memory::{
    CreateFileMappingA, FILE_MAP_ALL_ACCESS, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingA, PAGE_READWRITE, UnmapViewOfFile, VirtualQuery,
};
use windows::Win32::System::Threading::{CreateMutexA, CreateSemaphoreA, ReleaseMutex, ReleaseSemaphore, WaitForSingleObject};
use windows::core::{Interface, PCSTR};

use super::Frame;

const NAME_LEN: usize = 256;
const MAX_SENDERS: usize = 64;
const INFO_SIZE: usize = 280;
const LOCK_TIMEOUT_MS: u32 = 67;
const NAMES_MAP: &str = "SpoutSenderNames";
const ACTIVE_MAP: &str = "ActiveSenderName";

/// Names registered by this process (to mark them in lists).
fn ours() -> &'static Mutex<HashSet<String>> {
    static OURS: std::sync::OnceLock<Mutex<HashSet<String>>> = std::sync::OnceLock::new();
    OURS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn cstr(text: &str) -> Vec<u8> {
    let mut bytes: Vec<u8> = text.bytes().filter(|b| *b != 0).collect();
    bytes.push(0);
    bytes
}

/// A named Win32 handle closed on drop.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: the handle is ours and closed once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

// SAFETY: Win32 handles of mutexes, semaphores and mappings can be used from
// any thread.
unsafe impl Send for Owned {}

/// A named shared memory with its `<name>_mutex`, like `SpoutSharedMemory`.
struct SharedMemory {
    _map: Owned,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    size: usize,
    mutex: Owned,
}

// SAFETY: the view is plain shared memory, accessed under the named mutex.
unsafe impl Send for SharedMemory {}

impl SharedMemory {
    /// Creates the map (or opens it when another program made it).
    fn create(name: &str, size: usize) -> windows::core::Result<Self> {
        let name_c = cstr(name);
        let mutex_c = cstr(&format!("{name}_mutex"));
        // SAFETY: valid NUL-terminated names; the handles are owned by `Self`.
        unsafe {
            let map = Owned(CreateFileMappingA(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, size as u32, PCSTR(name_c.as_ptr()))?);
            let view = MapViewOfFile(map.0, FILE_MAP_ALL_ACCESS, 0, 0, 0);
            if view.Value.is_null() {
                return Err(windows::core::Error::from_win32());
            }
            let mutex = Owned(CreateMutexA(None, false, PCSTR(mutex_c.as_ptr()))?);
            let size = size.min(region_size(view));
            Ok(Self { _map: map, view, size, mutex })
        }
    }

    /// Opens a map another program made; `None` when there is none.
    fn open(name: &str, size: usize) -> Option<Self> {
        let name_c = cstr(name);
        let mutex_c = cstr(&format!("{name}_mutex"));
        // SAFETY: as above.
        unsafe {
            let map = Owned(OpenFileMappingA(FILE_MAP_ALL_ACCESS.0, false, PCSTR(name_c.as_ptr())).ok()?);
            let view = MapViewOfFile(map.0, FILE_MAP_ALL_ACCESS, 0, 0, 0);
            if view.Value.is_null() {
                return None;
            }
            let mutex = Owned(CreateMutexA(None, false, PCSTR(mutex_c.as_ptr())).ok()?);
            let size = size.min(region_size(view));
            Some(Self { _map: map, view, size, mutex })
        }
    }

    /// Runs `f` on the memory with the mutex held (`None` on timeout).
    fn with<R>(&self, f: impl FnOnce(&mut [u8]) -> R) -> Option<R> {
        // SAFETY: the mutex handle is valid; the view is `size` bytes long.
        unsafe {
            let wait = WaitForSingleObject(self.mutex.0, LOCK_TIMEOUT_MS);
            if wait != WAIT_OBJECT_0 && wait != WAIT_ABANDONED {
                return None;
            }
            let bytes = std::slice::from_raw_parts_mut(self.view.Value as *mut u8, self.size);
            let result = f(bytes);
            let _ = ReleaseMutex(self.mutex.0);
            Some(result)
        }
    }
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        // SAFETY: the view was mapped by us.
        let _ = unsafe { UnmapViewOfFile(self.view) };
    }
}

/// How many bytes a mapped view really has (a map made by another program
/// may be smaller than asked).
fn region_size(view: MEMORY_MAPPED_VIEW_ADDRESS) -> usize {
    let mut info = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: `view` is a mapped address; `info` is a valid out structure.
    let written = unsafe { VirtualQuery(Some(view.Value as *const c_void), &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
    if written == 0 { 0 } else { info.RegionSize }
}

fn read_names(bytes: &[u8]) -> Vec<String> {
    bytes
        .chunks(NAME_LEN)
        .take(MAX_SENDERS)
        .map_while(|slot| {
            let end = slot.iter().position(|b| *b == 0).unwrap_or(slot.len());
            (end > 0).then(|| String::from_utf8_lossy(&slot[..end]).into_owned())
        })
        .collect()
}

fn write_names(bytes: &mut [u8], names: &[String]) {
    let slots = (bytes.len() / NAME_LEN).min(MAX_SENDERS);
    for (i, slot) in bytes.chunks_mut(NAME_LEN).take(slots).enumerate() {
        match names.get(i) {
            Some(name) => {
                slot.fill(0);
                let raw = name.as_bytes();
                let n = raw.len().min(NAME_LEN - 1);
                slot[..n].copy_from_slice(&raw[..n]);
            }
            None => {
                slot[0] = 0;
                break;
            }
        }
    }
}

fn set_active(name: &str) {
    if let Ok(active) = SharedMemory::create(ACTIVE_MAP, NAME_LEN) {
        active.with(|bytes| {
            bytes.fill(0);
            let raw = name.as_bytes();
            let n = raw.len().min(NAME_LEN - 1);
            bytes[..n].copy_from_slice(&raw[..n]);
        });
        // Keep the map alive as long as the process: another program may
        // not have it open yet.
        std::mem::forget(active);
    }
}

fn active_name() -> Option<String> {
    let active = SharedMemory::open(ACTIVE_MAP, NAME_LEN)?;
    active.with(|bytes| read_names(&bytes[..NAME_LEN])).and_then(|names| names.into_iter().next())
}

/// Sender info as Spout writes it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SenderInfo {
    pub handle: u32,
    pub width: u32,
    pub height: u32,
    pub format: u32,
}

fn read_info(bytes: &[u8]) -> SenderInfo {
    let u = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap_or([0; 4]));
    SenderInfo { handle: u(0), width: u(4), height: u(8), format: u(12) }
}

fn write_info(bytes: &mut [u8], info: SenderInfo) {
    bytes[..INFO_SIZE].fill(0);
    bytes[0..4].copy_from_slice(&info.handle.to_le_bytes());
    bytes[4..8].copy_from_slice(&info.width.to_le_bytes());
    bytes[8..12].copy_from_slice(&info.height.to_le_bytes());
    bytes[12..16].copy_from_slice(&info.format.to_le_bytes());
    // usage 0; description: the path of this program; partner id 0.
    if let Ok(exe) = std::env::current_exe() {
        let path = exe.to_string_lossy();
        let raw = path.as_bytes();
        let n = raw.len().min(255);
        bytes[20..20 + n].copy_from_slice(&raw[..n]);
    }
}

/// The senders of this computer.
pub fn senders() -> Result<Vec<oxide_protocol::outputs::SpoutSender>, String> {
    let Some(list) = SharedMemory::open(NAMES_MAP, NAME_LEN * MAX_SENDERS) else { return Ok(Vec::new()) };
    let names = list.with(|bytes| read_names(bytes)).unwrap_or_default();
    let active = active_name();
    let ours = ours().lock().map(|o| o.clone()).unwrap_or_default();
    let senders = names
        .into_iter()
        .map(|name| {
            let info = SharedMemory::open(&name, INFO_SIZE).and_then(|m| m.with(|b| read_info(b))).unwrap_or_default();
            oxide_protocol::outputs::SpoutSender { active: active.as_deref() == Some(name.as_str()), ours: ours.contains(&name), width: info.width, height: info.height, name }
        })
        .collect();
    Ok(senders)
}

fn device() -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device = None;
    let mut context = None;
    // SAFETY: out pointers are valid for the call.
    unsafe {
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, Some(&[D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context))?;
    }
    match (device, context) {
        (Some(device), Some(context)) => Ok((device, context)),
        _ => Err(windows::core::Error::from_win32()),
    }
}

fn named_mutex(name: &str) -> Option<Owned> {
    let c = cstr(name);
    // SAFETY: valid name.
    unsafe { CreateMutexA(None, false, PCSTR(c.as_ptr())).ok().map(Owned) }
}

/// Sends the picture of an output as a Spout sender, from a thread.
pub struct Sender {
    name: String,
    frames: SyncSender<Frame>,
    sent: Arc<Mutex<(u32, Instant, f32)>>,
}

impl Sender {
    pub fn new(name: &str) -> Result<Self, String> {
        let name = name.trim().chars().take(NAME_LEN - 1).collect::<String>();
        if name.is_empty() {
            return Err("no name".into());
        }
        let (frames, inbox) = sync_channel::<Frame>(2);
        let sent = Arc::new(Mutex::new((0u32, Instant::now(), 0.0f32)));
        let (ready_tx, ready_rx) = sync_channel::<Result<(), String>>(1);
        let thread_name = name.clone();
        let counter = sent.clone();
        std::thread::Builder::new()
            .name(format!("spout-send-{name}"))
            .spawn(move || send_thread(thread_name, inbox, counter, ready_tx))
            .map_err(|e| e.to_string())?;
        ready_rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "Spout did not start".to_string())??;
        Ok(Self { name, frames, sent })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Queues a frame; dropped when the thread is still busy with the last.
    pub fn send(&mut self, frame: Frame) {
        match self.frames.try_send(frame) {
            Ok(()) | Err(TrySendError::Full(_)) => {}
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    /// Frames sent in the last second.
    pub fn fps(&self) -> f32 {
        self.sent.lock().map(|s| s.2).unwrap_or(0.0)
    }
}

struct Registered {
    name: String,
    list: SharedMemory,
    _info: SharedMemory,
}

impl Drop for Registered {
    fn drop(&mut self) {
        let name = self.name.clone();
        let remaining = self.list.with(|bytes| {
            let mut names = read_names(bytes);
            names.retain(|n| *n != name);
            write_names(bytes, &names);
            names
        });
        if let Some(remaining) = remaining
            && active_name().as_deref() == Some(name.as_str())
        {
            set_active(remaining.first().map(String::as_str).unwrap_or(""));
        }
        if let Ok(mut ours) = ours().lock() {
            ours.remove(&name);
        }
    }
}

fn register(name: &str) -> Result<Registered, String> {
    let list = SharedMemory::create(NAMES_MAP, NAME_LEN * MAX_SENDERS).map_err(|e| format!("sender list: {e}"))?;
    let registered = list
        .with(|bytes| {
            let mut names = read_names(bytes);
            if names.iter().any(|n| n == name) {
                return Err(format!("another program already sends {name:?}"));
            }
            if names.len() >= MAX_SENDERS {
                return Err("too many Spout senders".into());
            }
            names.push(name.to_owned());
            write_names(bytes, &names);
            Ok(())
        })
        .ok_or_else(|| "the Spout sender list is busy".to_string())?;
    registered?;
    let info = SharedMemory::create(name, INFO_SIZE).map_err(|e| format!("sender info: {e}"))?;
    set_active(name);
    if let Ok(mut ours) = ours().lock() {
        ours.insert(name.to_owned());
    }
    Ok(Registered { name: name.to_owned(), list, _info: info })
}

fn send_thread(name: String, inbox: Inbox<Frame>, counter: Arc<Mutex<(u32, Instant, f32)>>, ready: SyncSender<Result<(), String>>) {
    let setup = (|| -> Result<_, String> {
        let (device, context) = device().map_err(|e| format!("Direct3D 11: {e}"))?;
        let registered = register(&name)?;
        let access = named_mutex(&format!("{name}_SpoutAccessMutex")).ok_or("access mutex")?;
        let c = cstr(&format!("{name}_Count_Semaphore"));
        // SAFETY: valid name.
        let semaphore = unsafe { CreateSemaphoreA(None, 1, i32::MAX, PCSTR(c.as_ptr())).ok().map(Owned) };
        Ok((device, context, registered, access, semaphore))
    })();
    let (device, context, registered, access, semaphore) = match setup {
        Ok(parts) => {
            let _ = ready.send(Ok(()));
            parts
        }
        Err(err) => {
            let _ = ready.send(Err(err));
            return;
        }
    };
    let info_map = match SharedMemory::open(&name, INFO_SIZE) {
        Some(map) => map,
        None => return,
    };
    let mut texture: Option<(ID3D11Texture2D, u32, u32)> = None;
    let mut bgra = Vec::new();
    while let Ok(frame) = inbox.recv() {
        let (w, h) = (frame.width, frame.height);
        if texture.as_ref().is_none_or(|(_, tw, th)| (*tw, *th) != (w, h)) {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
            };
            let mut created = None;
            // SAFETY: valid descriptor and out pointer.
            if unsafe { device.CreateTexture2D(&desc, None, Some(&mut created)) }.is_err() {
                continue;
            }
            let Some(created) = created else { continue };
            let Ok(resource) = created.cast::<IDXGIResource>() else { continue };
            // SAFETY: the texture was created with the legacy shared flag.
            let Ok(handle) = (unsafe { resource.GetSharedHandle() }) else { continue };
            let info = SenderInfo { handle: handle.0 as usize as u32, width: w, height: h, format: DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32 };
            info_map.with(|bytes| write_info(bytes, info));
            texture = Some((created, w, h));
        }
        let Some((tex, ..)) = texture.as_ref() else { continue };
        bgra.clear();
        bgra.extend(frame.rgba.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]));
        // SAFETY: the mutex is valid; the data covers the texture.
        unsafe {
            let wait = WaitForSingleObject(access.0, LOCK_TIMEOUT_MS);
            if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
                context.UpdateSubresource(tex, 0, None, bgra.as_ptr() as *const c_void, w * 4, 0);
                context.Flush();
                if let Some(semaphore) = semaphore.as_ref()
                    && WaitForSingleObject(semaphore.0, 0) == WAIT_OBJECT_0
                {
                    let _ = ReleaseSemaphore(semaphore.0, 2, None);
                }
                let _ = ReleaseMutex(access.0);
            }
        }
        if let Ok(mut c) = counter.lock() {
            c.0 += 1;
            let elapsed = c.1.elapsed().as_secs_f32();
            if elapsed >= 1.0 {
                c.2 = c.0 as f32 / elapsed;
                c.0 = 0;
                c.1 = Instant::now();
            }
        }
    }
    drop(registered);
}

/// The latest frame a Spout input received.
#[derive(Default)]
struct Latest {
    frame: Option<Frame>,
    serial: u64,
    error: Option<String>,
    name: String,
}

struct Input {
    latest: Arc<Mutex<Latest>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    image: Option<Handle<Image>>,
    serial: u64,
    used: bool,
}

impl Drop for Input {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Spout inputs, one per sender name asked for (empty: the active sender).
#[derive(Resource, Default)]
pub struct Receivers {
    inputs: HashMap<String, Input>,
}

impl Receivers {
    /// The texture of a sender, copied into an image of the game.
    pub fn picture(&mut self, sender: &str, images: &mut Assets<Image>) -> Result<(Handle<Image>, UVec2, String), String> {
        let key = sender.trim().to_owned();
        let input = self.inputs.entry(key.clone()).or_insert_with(|| {
            let latest = Arc::new(Mutex::new(Latest::default()));
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (l, s, k) = (latest.clone(), stop.clone(), key.clone());
            let _ = std::thread::Builder::new().name(format!("spout-receive-{key}")).spawn(move || receive_thread(k, l, s));
            Input { latest, stop, image: None, serial: 0, used: true }
        });
        input.used = true;
        let latest = input.latest.lock().map_err(|_| "Spout input stopped".to_string())?;
        let name = if latest.name.is_empty() { key.clone() } else { latest.name.clone() };
        if let Some(frame) = latest.frame.as_ref() {
            let size = UVec2::new(frame.width, frame.height);
            if latest.serial != input.serial {
                input.serial = latest.serial;
                let data = frame.rgba.as_ref().clone();
                let same_size = input.image.as_ref().and_then(|h| images.get(h)).is_some_and(|image| image.width() == size.x && image.height() == size.y);
                if let Some(handle) = input.image.as_ref().filter(|_| same_size) {
                    if let Some(mut image) = images.get_mut(handle) {
                        image.data = Some(data);
                    }
                } else {
                    let image = Image::new(Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 }, TextureDimension::D2, data, TextureFormat::Rgba8UnormSrgb, RenderAssetUsages::default());
                    input.image = Some(images.add(image));
                }
            }
            if let Some(image) = &input.image {
                return Ok((image.clone(), size, name));
            }
        }
        Err(latest.error.clone().unwrap_or_else(|| if key.is_empty() { "no Spout sender on this computer".into() } else { format!("no Spout sender {key:?}") }))
    }

    /// Inputs nobody asked for this frame stop.
    pub fn forget_unused(&mut self) {
        self.inputs.retain(|_, input| std::mem::replace(&mut input.used, false));
    }
}

fn receive_thread(wanted: String, latest: Arc<Mutex<Latest>>, stop: Arc<std::sync::atomic::AtomicBool>) {
    let (device, context) = match device() {
        Ok(parts) => parts,
        Err(err) => {
            if let Ok(mut l) = latest.lock() {
                l.error = Some(format!("Direct3D 11: {err}"));
            }
            return;
        }
    };
    let mut opened: Option<(u32, ID3D11Texture2D, ID3D11Texture2D, SenderInfo, Option<Owned>)> = None;
    let mut serial = 0u64;
    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(8));
        let name = if wanted.is_empty() { active_name().unwrap_or_default() } else { wanted.clone() };
        let info = (!name.is_empty()).then(|| SharedMemory::open(&name, INFO_SIZE).and_then(|m| m.with(|b| read_info(b)))).flatten();
        let Some(info) = info.filter(|i| i.handle != 0 && i.width > 0 && i.height > 0) else {
            opened = None;
            if let Ok(mut l) = latest.lock() {
                l.frame = None;
                l.error = Some(if name.is_empty() { "no Spout sender on this computer".into() } else { format!("no Spout sender {name:?}") });
            }
            continue;
        };
        if opened.as_ref().is_none_or(|(_, _, _, current, _)| *current != info) {
            opened = None;
            // SAFETY: the handle comes from the sender's shared memory; a
            // stale one fails here and is retried.
            let mut shared: Option<ID3D11Texture2D> = None;
            let result = unsafe { device.OpenSharedResource(HANDLE(info.handle as usize as *mut c_void), &mut shared) };
            let (Ok(()), Some(shared)) = (result, shared) else { continue };
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            // SAFETY: valid texture.
            unsafe { shared.GetDesc(&mut desc) };
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
                MipLevels: 1,
                ArraySize: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..desc
            };
            let mut staging = None;
            // SAFETY: valid descriptor.
            if unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }.is_err() {
                continue;
            }
            let Some(staging) = staging else { continue };
            opened = Some((info.handle, shared, staging, info, named_mutex(&format!("{name}_SpoutAccessMutex"))));
        }
        let Some((_, shared, staging, info, access)) = opened.as_ref() else { continue };
        let format = {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            // SAFETY: valid texture.
            unsafe { staging.GetDesc(&mut desc) };
            desc.Format
        };
        // SAFETY: valid textures and mutex; the mapped memory is read within
        // its row pitch.
        let pixels = unsafe {
            if let Some(access) = access {
                let wait = WaitForSingleObject(access.0, LOCK_TIMEOUT_MS);
                if wait != WAIT_OBJECT_0 && wait != WAIT_ABANDONED {
                    continue;
                }
            }
            context.CopyResource(staging, shared);
            if let Some(access) = access {
                let _ = ReleaseMutex(access.0);
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_err() {
                continue;
            }
            let mut rgba = Vec::with_capacity((info.width * info.height * 4) as usize);
            for row in 0..info.height as usize {
                let line = std::slice::from_raw_parts((mapped.pData as *const u8).add(row * mapped.RowPitch as usize), info.width as usize * 4);
                rgba.extend_from_slice(line);
            }
            context.Unmap(staging, 0);
            rgba
        };
        let pixels = to_rgba(pixels, format);
        serial += 1;
        if let Ok(mut l) = latest.lock() {
            l.frame = Some(Frame { width: info.width, height: info.height, rgba: Arc::new(pixels) });
            l.serial = serial;
            l.error = None;
            l.name = name;
        }
    }
}

fn to_rgba(mut pixels: Vec<u8>, format: DXGI_FORMAT) -> Vec<u8> {
    if format == DXGI_FORMAT_B8G8R8A8_UNORM || format.0 == 87 || format.0 == 91 {
        for p in pixels.chunks_exact_mut(4) {
            p.swap(0, 2);
        }
    } else if format != DXGI_FORMAT_R8G8B8A8_UNORM && format.0 != 29 {
        // Other formats (16-bit, float) are not read: grey.
        pixels.fill(128);
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        let mut bytes = vec![0xAAu8; NAME_LEN * 4];
        write_names(&mut bytes, &["A".into(), "Second sender".into()]);
        assert_eq!(read_names(&bytes), vec!["A".to_string(), "Second sender".to_string()]);
        write_names(&mut bytes, &[]);
        assert!(read_names(&bytes).is_empty());
    }

    #[test]
    fn info_layout_matches_spout() {
        let mut bytes = vec![0u8; INFO_SIZE];
        write_info(&mut bytes, SenderInfo { handle: 0x1234, width: 1920, height: 1080, format: 87 });
        assert_eq!(&bytes[0..4], &0x1234u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &1920u32.to_le_bytes());
        assert_eq!(&bytes[12..16], &87u32.to_le_bytes());
        assert_eq!(&bytes[276..280], &[0, 0, 0, 0]);
        assert_eq!(read_info(&bytes), SenderInfo { handle: 0x1234, width: 1920, height: 1080, format: 87 });
    }

    /// A real round trip through Spout: our sender, our receiver, the GPU.
    #[test]
    fn send_and_receive_through_spout() {
        if device().is_err() {
            return; // no GPU (CI)
        }
        let name = format!("Oxide test {}", std::process::id());
        let mut sender = Sender::new(&name).expect("sender");
        assert!(senders().unwrap().iter().any(|s| s.name == name && s.ours));
        let mut rgba = vec![0u8; 64 * 32 * 4];
        for p in rgba.chunks_exact_mut(4) {
            p.copy_from_slice(&[200, 100, 50, 255]);
        }
        let frame = Frame { width: 64, height: 32, rgba: Arc::new(rgba) };
        let mut receivers = Receivers::default();
        let mut images = Assets::<Image>::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        let picture = loop {
            sender.send(frame.clone());
            std::thread::sleep(Duration::from_millis(20));
            if let Ok(found) = receivers.picture(&name, &mut images) {
                break found;
            }
            assert!(Instant::now() < deadline, "nothing received");
        };
        assert_eq!(picture.1, UVec2::new(64, 32));
        let image = images.get(&picture.0).unwrap();
        assert_eq!(&image.data.as_ref().unwrap()[0..4], &[200, 100, 50, 255]);
        drop(sender);
        std::thread::sleep(Duration::from_millis(200));
        assert!(!senders().unwrap().iter().any(|s| s.name == name));
    }
}
