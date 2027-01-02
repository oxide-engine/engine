//! Oxide: what the graphics card was doing when it was lost.
//!
//! `VK_ERROR_DEVICE_LOST` says nothing of why. Where the card offers
//! `VK_NV_device_diagnostic_checkpoints`, each pass has a mark at its beginning and one at its
//! end, which the driver keeps also after the loss: the last that the card reached, and the
//! last that it went beyond with all its work. `VK_EXT_device_fault` adds the addresses it
//! could not read or write. The first call that finds the device lost writes both in the log,
//! once.
//!
//! A mark is a number, never an address: nothing has to stay alive for the driver. What each
//! number means is in [`Checkpoints::submitted`], in the order of the submissions, and so the
//! passes between the two marks have a name too.
//!
//! `OXIDE_GPU_CHECKPOINTS=0` turns all of it off.

use alloc::{
    borrow::ToOwned,
    boxed::Box,
    collections::VecDeque,
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use core::{
    ffi::{c_char, CStr},
    fmt::Write,
    ptr,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Duration,
};

use ash::{ext, nv, vk};
use hashbrown::HashSet;
use parking_lot::Mutex;

/// The marks that are kept: some frames, more than the card can have before it.
const KEPT: usize = 8192;
/// The names that are kept for good. Those of passes are some hundreds; a program that makes
/// new ones at every frame stops here.
const NAMES: usize = 4096;
/// The passes written in the log, of those that were begun.
const SHOWN: usize = 12;
/// How long to wait for who is using the queue. It is on its way out: the device is lost.
const QUEUE_WITHIN: Duration = Duration::from_secs(1);

/// The extensions to ask for, where the card has them.
pub(super) fn extensions() -> &'static [&'static CStr] {
    if std::env::var_os("OXIDE_GPU_CHECKPOINTS").is_some_and(|value| value == "0") {
        &[]
    } else {
        &[nv::device_diagnostic_checkpoints::NAME, ext::device_fault::NAME]
    }
}

/// The beginning or the end of a pass. Passes are not one inside the other: in a command
/// buffer each beginning is followed by its end.
#[derive(Clone, Copy, Debug)]
pub(super) struct Mark {
    number: usize,
    label: &'static str,
    ends: bool,
}

pub(super) struct Checkpoints {
    marks: Option<nv::device_diagnostic_checkpoints::Device>,
    fault: Option<ext::device_fault::Device>,
    /// To hold while the driver is given the queue, which is not for two threads at once:
    /// who finds the device lost may be waiting for a fence while another submits.
    pub(super) queue: Mutex<()>,
    names: Mutex<HashSet<&'static str>>,
    next: AtomicUsize,
    submitted: Mutex<VecDeque<Mark>>,
    told: AtomicBool,
}

impl Checkpoints {
    pub(super) fn new(
        marks: Option<nv::device_diagnostic_checkpoints::Device>,
        fault: Option<ext::device_fault::Device>,
    ) -> Self {
        Self {
            marks,
            fault,
            queue: Mutex::new(()),
            names: Mutex::default(),
            // Zero would be a null pointer.
            next: AtomicUsize::new(1),
            submitted: Mutex::default(),
            told: AtomicBool::new(false),
        }
    }

    fn name(&self, label: &str) -> &'static str {
        let mut names = self.names.lock();
        if let Some(name) = names.get(label) {
            return name;
        }
        if names.len() >= NAMES {
            return "(one of too many names)";
        }
        let name: &'static str = Box::leak(label.to_owned().into_boxed_str());
        names.insert(name);
        name
    }

    /// The commands that are about to be given to the driver, in its order.
    pub(super) fn submit<'a>(&self, marks: impl Iterator<Item = &'a [Mark]>) {
        if self.marks.is_none() {
            return;
        }
        let mut submitted = self.submitted.lock();
        for marks in marks {
            submitted.extend(marks);
        }
        let old = submitted.len().saturating_sub(KEPT);
        submitted.drain(..old);
    }

    /// The device is lost: the first who finds it writes in the log what the card was doing.
    /// Not with [`Self::queue`] held.
    #[cold]
    pub(super) fn tell(&self, queue: vk::Queue) {
        if self.told.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut text = String::from("The graphics card stopped working and the device is lost.");
        match &self.marks {
            None => text.push_str("\n  Passes: unknown, this card keeps no marks of them."),
            Some(marks) => match self.reached(marks, queue) {
                None => text.push_str("\n  Passes: unknown, the queue is still in use."),
                Some(reached) => {
                    let submitted = self.submitted.lock().iter().copied().collect::<Vec<_>>();
                    text.push_str(&passes(&submitted, &reached));
                }
            },
        }
        if let Some(fault) = &self.fault {
            text.push_str(&what_failed(fault));
        }
        log::error!("{text}");
    }

    /// The last mark that got to each stage of the card.
    fn reached(
        &self,
        marks: &nv::device_diagnostic_checkpoints::Device,
        queue: vk::Queue,
    ) -> Option<Vec<(vk::PipelineStageFlags, usize)>> {
        let _queue = self.queue.try_lock_for(QUEUE_WITHIN)?;
        let get = marks.fp().get_queue_checkpoint_data_nv;
        let mut count = 0;
        // SAFETY: the queue is of this device, which is lost, and nobody else is using it.
        unsafe { get(queue, &mut count, ptr::null_mut()) };
        let mut data = vec![vk::CheckpointDataNV::default(); count as usize];
        // SAFETY: as above, and there is room for `count`.
        unsafe { get(queue, &mut count, data.as_mut_ptr()) };
        data.truncate(count as usize);
        Some(data.iter().map(|data| (data.stage, data.p_checkpoint_marker.addr())).collect())
    }
}

impl super::CommandEncoder {
    /// A pass begins here. To call outside of a render pass.
    pub(super) fn begin_mark(&mut self, label: &str) {
        if self.device.checkpoints.marks.is_some() {
            let label = self.device.checkpoints.name(label);
            self.mark(label, false);
            self.marked = Some(label);
        }
    }

    /// The pass begun last ends here.
    pub(super) fn end_mark(&mut self) {
        if let Some(label) = self.marked.take() {
            self.mark(label, true);
        }
    }

    fn mark(&mut self, label: &'static str, ends: bool) {
        let checkpoints = &self.device.checkpoints;
        let Some(marks) = &checkpoints.marks else {
            return;
        };
        let number = checkpoints.next.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the command buffer is recording, and the driver does not read what the
        // marker points to.
        unsafe { marks.cmd_set_checkpoint(self.active, ptr::without_provenance(number)) };
        self.marks.push(Mark { number, label, ends });
    }
}

/// The passes between the last mark that the card went beyond and the last that it reached.
fn passes(submitted: &[Mark], reached: &[(vk::PipelineStageFlags, usize)]) -> String {
    let place = |number: usize| submitted.iter().rposition(|mark| mark.number == number);
    let done = reached
        .iter()
        .filter(|(stage, _)| *stage == vk::PipelineStageFlags::BOTTOM_OF_PIPE)
        .filter_map(|&(_, number)| place(number))
        .max();
    let begun = reached.iter().filter_map(|&(_, number)| place(number)).max();
    let Some(begun) = begun else {
        // What the driver did say, for who reads the log of a game.
        let said = reached.iter().map(|(stage, number)| format!("{number} at {stage:?}")).collect::<Vec<_>>();
        let (first, last) = (submitted.first(), submitted.last());
        let range = first.zip(last).map_or((0, 0), |(first, last)| (first.number, last.number));
        return format!(
            "\n  Passes: unknown, the card reached no mark that is still known ({} marks: {}; kept: {} from {} to {}).",
            said.len(),
            said[..said.len().min(SHOWN)].join(", "),
            submitted.len(),
            range.0,
            range.1
        );
    };
    let is_done = |place: usize| done.is_some_and(|done| place <= done);

    let mut text = String::new();
    let last = submitted[..=begun]
        .iter()
        .enumerate()
        .rfind(|&(place, mark)| mark.ends && is_done(place));
    let _ = write!(
        text,
        "\n  Last pass that ended: {}",
        last.map_or("unknown", |(_, mark)| mark.label)
    );
    let open = submitted[..=begun]
        .iter()
        .enumerate()
        .filter(|&(place, mark)| !mark.ends && !is_done(place + 1))
        .map(|(_, mark)| mark.label)
        .collect::<Vec<_>>();
    // Without a mark that it went beyond, all that is known is the last that it reached.
    let open = if done.is_some() { &open[..] } else { &open[open.len().saturating_sub(1)..] };
    if open.is_empty() {
        let next = submitted[begun..].iter().find(|mark| !mark.ends);
        let _ = write!(
            text,
            "\n  Passes that had begun and not ended: none, it was copying before {}",
            next.map_or("the end of the commands", |mark| mark.label)
        );
    } else {
        let _ = write!(
            text,
            "\n  Passes that had begun and not ended, the first is the likeliest: {}",
            open[..open.len().min(SHOWN)].join(", ")
        );
        if open.len() > SHOWN {
            let _ = write!(text, " and {} more", open.len() - SHOWN);
        }
    }
    text
}

/// What `VK_EXT_device_fault` knows.
fn what_failed(fault: &ext::device_fault::Device) -> String {
    let get = fault.fp().get_device_fault_info_ext;
    let mut counts = vk::DeviceFaultCountsEXT::default();
    // SAFETY: the device is lost, and the feature is on ([`super::Adapter`]).
    let asked = unsafe { get(fault.device(), &mut counts, ptr::null_mut()) };
    if asked != vk::Result::SUCCESS {
        return format!("\n  The driver does not say what failed ({asked:?}).");
    }
    let mut addresses =
        vec![vk::DeviceFaultAddressInfoEXT::default(); counts.address_info_count as usize];
    let mut vendor =
        vec![vk::DeviceFaultVendorInfoEXT::default(); counts.vendor_info_count as usize];
    // The dump of the vendor is for its own tools.
    counts.vendor_binary_size = 0;
    let mut info = vk::DeviceFaultInfoEXT::default();
    info.p_address_infos = addresses.as_mut_ptr();
    info.p_vendor_infos = vendor.as_mut_ptr();
    // SAFETY: as above, and the two lists have the room that `counts` says.
    let asked = unsafe { get(fault.device(), &mut counts, &mut info) };
    if asked != vk::Result::SUCCESS && asked != vk::Result::INCOMPLETE {
        return format!("\n  The driver does not say what failed ({asked:?}).");
    }
    addresses.truncate(counts.address_info_count as usize);
    vendor.truncate(counts.vendor_info_count as usize);

    let mut text = format!("\n  The driver says: {}", words(&info.description));
    for address in &addresses {
        let what = match address.address_type {
            vk::DeviceFaultAddressTypeEXT::NONE => continue,
            vk::DeviceFaultAddressTypeEXT::READ_INVALID => "read where there is no memory".to_owned(),
            vk::DeviceFaultAddressTypeEXT::WRITE_INVALID => "wrote where there is no memory".to_owned(),
            other => format!("{other:?}"),
        };
        let _ = write!(
            text,
            "\n  At {:#x}, give or take {:#x}: {what}",
            address.reported_address, address.address_precision
        );
    }
    for vendor in &vendor {
        let _ = write!(
            text,
            "\n  {}: code {:#x}, data {:#x}",
            words(&vendor.description),
            vendor.vendor_fault_code,
            vendor.vendor_fault_data
        );
    }
    text
}

/// The text in a fixed room, also without the zero at its end.
fn words(text: &[c_char]) -> String {
    let bytes = text.iter().map(|&c| c as u8).take_while(|&c| c != 0).collect::<Vec<_>>();
    match String::from_utf8_lossy(&bytes).trim() {
        "" => "nothing".to_owned(),
        words => words.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOP: vk::PipelineStageFlags = vk::PipelineStageFlags::TOP_OF_PIPE;
    const BOTTOM: vk::PipelineStageFlags = vk::PipelineStageFlags::BOTTOM_OF_PIPE;

    /// Numbers are given while recording, in any order: what counts is the submission.
    fn frame(labels: &[&'static str]) -> Vec<Mark> {
        let count = labels.len();
        labels
            .iter()
            .enumerate()
            .flat_map(|(i, label)| {
                let number = (count - i) * 2;
                [false, true].map(|ends| Mark { number: number + usize::from(ends), label, ends })
            })
            .collect()
    }

    fn number(frame: &[Mark], label: &str, ends: bool) -> usize {
        frame.iter().find(|mark| mark.label == label && mark.ends == ends).unwrap().number
    }

    #[test]
    fn the_log_names_the_passes_that_did_not_end() {
        let frame = frame(&["shadows", "lights", "smoke", "sky"]);
        let after = |bottom: (&str, bool), top: (&str, bool)| {
            passes(&frame, &[(TOP, number(&frame, top.0, top.1)), (BOTTOM, number(&frame, bottom.0, bottom.1))])
        };
        // Two at once: the one in between has no mark among those reached, and is named.
        let text = after(("shadows", true), ("smoke", false));
        assert!(text.contains("ended: shadows\n"), "{text}");
        assert!(text.ends_with("likeliest: lights, smoke"), "{text}");
        // All the commands of a pass were read, and its work is not done.
        let text = after(("lights", false), ("lights", true));
        assert!(text.contains("ended: shadows\n") && text.ends_with("likeliest: lights"), "{text}");
        // Between two passes.
        let text = after(("lights", true), ("lights", true));
        assert!(text.contains("ended: lights\n") && text.ends_with("none, it was copying before smoke"), "{text}");
        let text = after(("sky", true), ("sky", true));
        assert!(text.ends_with("before the end of the commands"), "{text}");
    }

    #[test]
    fn the_log_says_what_it_does_not_know() {
        let frame = frame(&["shadows", "lights"]);
        // No pass went through yet.
        let text = passes(&frame, &[(TOP, number(&frame, "lights", false))]);
        assert!(text.contains("ended: unknown\n") && text.ends_with("likeliest: lights"), "{text}");
        // Marks of too long ago, and none.
        assert!(passes(&frame, &[(TOP, 99), (BOTTOM, 98)]).contains("unknown"));
        assert!(passes(&frame, &[]).contains("unknown"));
        assert!(passes(&[], &[(TOP, 1)]).contains("unknown"));
        assert_eq!(words(&[b'o' as c_char, b'k' as c_char]), "ok");
        assert_eq!(words(&[0; 4]), "nothing");
    }

    #[test]
    fn a_long_list_is_cut() {
        let frame = frame(&["pass"; 40]);
        let text = passes(&frame, &[(BOTTOM, frame[1].number), (TOP, frame[79].number)]);
        assert!(text.ends_with(&format!("and {} more", 39 - SHOWN)), "{text}");
    }

    #[test]
    fn names_are_kept_once_and_not_without_end() {
        let checkpoints = Checkpoints::new(None, None);
        let first = checkpoints.name("shadows");
        assert!(ptr::eq(first, checkpoints.name(&String::from("shadows"))));
        for n in 0..NAMES + 10 {
            checkpoints.name(&format!("pass {n}"));
        }
        assert_eq!(checkpoints.names.lock().len(), NAMES);
        assert_eq!(checkpoints.name("shadows"), "shadows");
    }
}
