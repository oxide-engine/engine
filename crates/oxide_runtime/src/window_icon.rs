//! The icon of the game's window, in its title bar, in the taskbar and in Alt+Tab: the one of
//! the executable, which the packager puts there. A game that was not packaged has none and
//! shows the engine's.

use bevy::ecs::system::NonSendMarker;
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, RawHandleWrapper};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, GetSystemMetrics, HICON, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SM_CXICON, SM_CXSMICON, SendMessageW, WM_SETICON,
};
use windows::core::PCWSTR;

/// Resource of the icon in a packaged game (`oxide_build::package::resources`).
const RESOURCE: u16 = 1;

pub(crate) struct WindowIconPlugin;

impl Plugin for WindowIconPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, set_icon);
    }
}

/// `NonSendMarker`: the message goes to the window from its own thread.
fn set_icon(windows: Query<&RawHandleWrapper, (With<PrimaryWindow>, Added<RawHandleWrapper>)>, _main_thread: NonSendMarker) {
    for hwnd in windows.iter().filter_map(oxide_remote::host_window::hwnd_of) {
        for (which, metric) in [(ICON_BIG, SM_CXICON), (ICON_SMALL, SM_CXSMICON)] {
            let side = unsafe { GetSystemMetrics(metric) };
            if let Some(icon) = own_icon(side).or_else(|| engine_icon(side)) {
                // The icon lives as long as the window, that is as the game.
                unsafe { SendMessageW(HWND(hwnd as _), WM_SETICON, Some(WPARAM(which as usize)), Some(LPARAM(icon.0 as isize))) };
            }
        }
    }
}

/// The name of the game that the packager wrote in this executable. `None` when it was
/// not packaged.
pub(crate) fn packaged_name() -> Option<String> {
    name_of(&std::env::current_exe().ok()?)
}

fn name_of(executable: &std::path::Path) -> Option<String> {
    use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    use windows::core::HSTRING;
    let path = HSTRING::from(executable);
    let size = unsafe { GetFileVersionInfoSizeW(&path, None) };
    let mut info = vec![0u8; size as usize];
    if size == 0 || unsafe { GetFileVersionInfoW(&path, None, size, info.as_mut_ptr().cast()) }.is_err() {
        return None;
    }
    let (mut value, mut length) = (std::ptr::null_mut(), 0u32);
    // The language is the one the packager writes (`oxide_build::package::resources`).
    let key = HSTRING::from(r"\StringFileInfo\040904B0\ProductName");
    if !unsafe { VerQueryValueW(info.as_ptr().cast(), &key, &mut value, &mut length) }.as_bool() || value.is_null() {
        return None;
    }
    // SAFETY: Windows points into `info`, `length` characters long.
    let text = unsafe { std::slice::from_raw_parts(value.cast::<u16>(), length as usize) };
    let name = String::from_utf16_lossy(text).trim_end_matches('\0').trim().to_owned();
    (!name.is_empty()).then_some(name)
}

fn own_icon(side: i32) -> Option<HICON> {
    let module = unsafe { GetModuleHandleW(None) }.ok()?;
    let icon = unsafe { LoadImageW(Some(module.into()), PCWSTR(RESOURCE as usize as _), IMAGE_ICON, side, side, LR_DEFAULTCOLOR) }.ok()?;
    Some(HICON(icon.0))
}

fn engine_icon(side: i32) -> Option<HICON> {
    let picture = entry(oxide_project::DEFAULT_GAME_ICON, side as u32)?;
    unsafe { CreateIconFromResourceEx(picture, true, 0x0003_0000, side, side, LR_DEFAULTCOLOR) }.ok()
}

/// The picture of an `.ico` for this side: the smallest that is enough, else the largest.
fn entry(ico: &[u8], side: u32) -> Option<&[u8]> {
    let count = u16::from_le_bytes(ico.get(4..6)?.try_into().ok()?) as usize;
    let mut entries: Vec<(u32, &[u8])> = (0..count)
        .filter_map(|index| {
            let entry = ico.get(6 + index * 16..22 + index * 16)?;
            let number = |at: usize| u32::from_le_bytes(entry[at..at + 4].try_into().unwrap()) as usize;
            // 0 stands for 256.
            let width = if entry[0] == 0 { 256 } else { u32::from(entry[0]) };
            Some((width, ico.get(number(12)..number(12) + number(8))?))
        })
        .collect();
    entries.sort_by_key(|(width, _)| *width);
    entries.iter().find(|(width, _)| *width >= side).or(entries.last()).map(|(_, picture)| *picture)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_icon_opens_at_any_size() {
        for side in [16, 20, 32, 40, 256, 300] {
            assert!(engine_icon(side).is_some(), "{side}");
        }
    }

    #[test]
    fn the_name_is_read_from_the_executable() {
        let windows = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        // Not a program with translations, which has the name in their files.
        assert!(name_of(&windows.join("System32/ucrtbase.dll")).unwrap().contains("Windows"));
        // This test was not packaged.
        assert_eq!(packaged_name(), None);
    }

    #[test]
    fn the_system_starts() {
        IntoSystem::into_system(set_icon).initialize(&mut World::new());
    }
}
