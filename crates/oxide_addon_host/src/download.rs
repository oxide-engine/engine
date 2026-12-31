//! Large downloads from a server that is slow to each connection.
//!
//! The address of the installer gives a single connection a third of a megabyte per second
//! where thirty-two together get ten, and drops one now and then. So a file comes in parts, many
//! at once; a part that breaks goes on from its last byte; and the parts already on disk
//! stay for the next try, also in another program. A server that does not know about parts
//! gives the whole file, as before. Whoever calls checks the sum of the file.

use anyhow::{Context as _, Result, bail, ensure};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read as _;
use std::os::windows::fs::FileExt as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use sha2::{Digest as _, Sha256};
use std::time::Duration;

const PART: u64 = 4 * 1024 * 1024;
const CONNECTIONS: usize = 32;
/// A part that has not come after this long is asked for again, from where it is.
const PART_TIMEOUT: Duration = Duration::from_secs(90);
/// Tries in a row that brought nothing, after which the download fails.
const TRIES: u32 = 7;

/// What asks the addresses. One that starts with `https://` stays there: a server that sends
/// elsewhere without it would let anybody on the way answer in its place.
pub(crate) fn agent(url: &str, timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder().https_only(url.starts_with("https://")).timeout_global(Some(timeout)).build().into()
}

pub struct Download<'a> {
    pub url: &'a str,
    pub size: u64,
    /// What the file is: the parts of another one are thrown away.
    pub sha256: &'a str,
    pub path: &'a Path,
    /// Bytes on disk.
    pub received: &'a AtomicU64,
    pub cancel: &'a AtomicBool,
}

/// The parts on disk, next to the file: `sha256`, then a number per line.
pub fn list_path(path: &Path) -> PathBuf {
    // The whole name: in a folder of the user, `model.parts` may be a file of somebody else.
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".list");
    path.with_file_name(name)
}

fn parts_on_disk(path: &Path, size: u64, sha256: &str) -> BTreeSet<u64> {
    if std::fs::metadata(path).map_or(0, |file| file.len()) != size {
        return BTreeSet::new();
    }
    let text = std::fs::read_to_string(list_path(path)).unwrap_or_default();
    let mut lines = text.lines();
    if lines.next() != Some(sha256) {
        return BTreeSet::new();
    }
    lines.filter_map(|line| line.parse().ok()).filter(|part| part * PART < size).collect()
}

/// How much of a download that was interrupted is on the disk.
pub fn received(path: &Path, size: u64, sha256: &str) -> u64 {
    parts_on_disk(path, size, sha256).iter().map(|part| PART.min(size - part * PART)).sum()
}

enum Answer {
    /// The bytes come from here on.
    Part,
    /// The server has only the whole file.
    Whole,
}

/// Forgets the parts, once the file has its name or is thrown away.
pub fn forget_parts(path: &Path) {
    let _ = std::fs::remove_file(list_path(path));
}

impl Download<'_> {
    pub fn run(&self) -> Result<()> {
        self.run_and_keep_parts()?;
        forget_parts(self.path);
        Ok(())
    }

    /// The list of the parts stays: a file that is whole but was not checked to the end is not
    /// downloaded again. After the check, [`forget_parts`].
    pub fn run_and_keep_parts(&self) -> Result<()> {
        self.run_with(CONNECTIONS, Duration::from_millis(500))
    }

    fn run_with(&self, connections: usize, wait: Duration) -> Result<()> {
        let done = parts_on_disk(self.path, self.size, self.sha256);
        if done.is_empty() {
            // One left by another file would say that the new one, all zeros, has its parts.
            forget_parts(self.path);
        }
        let file = File::options().create(true).write(true).truncate(done.is_empty()).open(self.path);
        let file = file.with_context(|| format!("cannot write {}", self.path.display()))?;
        file.set_len(self.size)?;
        let length = |part: u64| PART.min(self.size - part * PART);
        self.received.store(done.iter().map(|part| length(*part)).sum(), Ordering::Relaxed);
        let left: Vec<u64> = (0..self.size.div_ceil(PART)).filter(|part| !done.contains(part)).collect();
        let done = Mutex::new(done);
        let next = AtomicU64::new(0);
        let failure: Mutex<Option<anyhow::Error>> = Mutex::new(None);
        let whole = AtomicBool::new(false);
        let agent = agent(self.url, PART_TIMEOUT);
        let stop = || self.cancel.load(Ordering::Relaxed) || whole.load(Ordering::Relaxed) || failure.lock().unwrap().is_some();
        std::thread::scope(|scope| {
            for _ in 0..connections.min(left.len()) {
                scope.spawn(|| {
                    while !stop() {
                        let Some(&part) = left.get(next.fetch_add(1, Ordering::Relaxed) as usize) else { return };
                        match self.part(&agent, &file, part * PART, length(part), wait, &stop) {
                            Ok(Some(Answer::Whole)) => whole.store(true, Ordering::Relaxed),
                            Ok(Some(Answer::Part)) => {
                                let mut done = done.lock().unwrap();
                                done.insert(part);
                                self.write_list(done.iter());
                            }
                            Ok(None) => return,
                            Err(error) => {
                                failure.lock().unwrap().get_or_insert(error);
                            }
                        }
                    }
                });
            }
        });
        if self.cancel.load(Ordering::Relaxed) {
            bail!("canceled");
        }
        if let Some(error) = failure.into_inner().unwrap() {
            return Err(error);
        }
        if whole.load(Ordering::Relaxed) {
            self.whole(&file)?;
            self.write_list((0..self.size.div_ceil(PART)).collect::<Vec<_>>().iter());
        }
        file.sync_all()?;
        Ok(())
    }

    /// Only to spend less the next time.
    fn write_list<'a>(&self, parts: impl Iterator<Item = &'a u64>) {
        let list: String = parts.map(|part| format!("\n{part}")).collect();
        let _ = std::fs::write(list_path(self.path), format!("{}{list}", self.sha256));
    }

    /// `None` when there is no reason to go on.
    fn part(&self, agent: &ureq::Agent, file: &File, start: u64, length: u64, wait: Duration, stop: &dyn Fn() -> bool) -> Result<Option<Answer>> {
        let (mut at, mut tries) = (0, 0);
        while at < length {
            if stop() {
                self.received.fetch_sub(at, Ordering::Relaxed);
                return Ok(None);
            }
            let before = at;
            match self.ask(agent, file, start, length, &mut at, stop) {
                Ok(Answer::Whole) => {
                    self.received.fetch_sub(at, Ordering::Relaxed);
                    return Ok(Some(Answer::Whole));
                }
                // An address that is wrong will not get better.
                Err(error) if matches!(error.downcast_ref(), Some(ureq::Error::StatusCode(400..=407 | 409..=428))) => return Err(error),
                Err(error) => {
                    tries = if at > before { 1 } else { tries + 1 };
                    if tries >= TRIES {
                        return Err(error);
                    }
                    std::thread::sleep(wait * (1 << (tries - 1)));
                }
                Ok(Answer::Part) => {}
            }
        }
        Ok(Some(Answer::Part))
    }

    /// Writes what one connection brings. `at` is where the part has arrived, also when it breaks.
    fn ask(&self, agent: &ureq::Agent, file: &File, start: u64, length: u64, at: &mut u64, stop: &dyn Fn() -> bool) -> Result<Answer> {
        let range = format!("bytes={}-{}", start + *at, start + length - 1);
        let mut response = agent.get(self.url).header("Range", &range).call()?;
        if response.status() != 206 {
            return Ok(Answer::Whole);
        }
        let mut body = response.body_mut().with_config().limit(length + 1).reader();
        let mut buffer = vec![0; 64 * 1024];
        while *at < length && !stop() {
            let read = body.read(&mut buffer)?;
            ensure!(read > 0, "the connection was closed");
            let read = read.min((length - *at) as usize);
            write_at(file, &buffer[..read], start + *at)?;
            *at += read as u64;
            self.received.fetch_add(read as u64, Ordering::Relaxed);
        }
        Ok(Answer::Part)
    }

    /// The file in one piece, from a server that has no parts.
    fn whole(&self, file: &File) -> Result<()> {
        let mut response = agent(self.url, Duration::from_secs(60 * 60)).get(self.url).call()?;
        let mut body = response.body_mut().with_config().limit(self.size + 1).reader();
        let mut buffer = vec![0; 256 * 1024];
        let mut at = 0;
        loop {
            self.received.store(at, Ordering::Relaxed);
            if self.cancel.load(Ordering::Relaxed) {
                bail!("canceled");
            }
            let read = body.read(&mut buffer)?;
            if read == 0 {
                return Ok(());
            }
            write_at(file, &buffer[..read], at)?;
            at += read as u64;
        }
    }
}

/// The SHA-256 of a file, in hexadecimal.
pub fn checksum(path: &Path) -> Result<String> {
    Ok(checksum_unless(path, &AtomicBool::new(false))?.unwrap_or_default())
}

/// [`checksum`], or `None` if `cancel` was set in the meantime.
pub fn checksum_unless(path: &Path, cancel: &AtomicBool) -> Result<Option<String>> {
    let mut file = File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(Some(hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()));
        }
        hash.update(&buffer[..read]);
    }
}

fn write_at(file: &File, mut bytes: &[u8], mut at: u64) -> std::io::Result<()> {
    while !bytes.is_empty() {
        let written = file.seek_write(bytes, at)?;
        (bytes, at) = (&bytes[written..], at + written as u64);
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;
    use std::sync::Arc;

    /// What the server does wrong.
    #[derive(Clone, Copy, PartialEq)]
    pub enum Fault {
        None,
        /// Two connections in three close halfway.
        Drops,
        NoRanges,
        /// After this many answers nothing works any more.
        Dies(u64),
    }

    pub fn sample(size: u64) -> Arc<Vec<u8>> {
        Arc::new((0..size).map(|i| (i * 31 % 251) as u8).collect())
    }

    /// A server that takes 40 ms to answer; it returns its address and counts the bytes sent.
    pub fn server(data: Arc<Vec<u8>>, fault: Fault) -> (String, Arc<AtomicU64>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/setup.exe", listener.local_addr().unwrap());
        let sent = Arc::new(AtomicU64::new(0));
        let (count, answers) = (sent.clone(), Arc::new(AtomicU64::new(0)));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (Ok(mut stream), data, count, answers) = (stream, data.clone(), count.clone(), answers.clone()) else { continue };
                std::thread::spawn(move || {
                    let mut range = None;
                    for line in BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok) {
                        if line.is_empty() {
                            break;
                        }
                        if let Some(value) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                            range = value.split_once('-').map(|(from, to)| (from.parse::<usize>().unwrap(), to.parse::<usize>().unwrap()));
                        }
                    }
                    std::thread::sleep(Duration::from_millis(40));
                    let answer = answers.fetch_add(1, Ordering::Relaxed);
                    if matches!(fault, Fault::Dies(after) if answer >= after) {
                        return;
                    }
                    let (code, bytes) = match range.filter(|_| fault != Fault::NoRanges) {
                        Some((from, to)) => ("206 Partial Content", &data[from..=to]),
                        None => ("200 OK", &data[..]),
                    };
                    let _ = write!(stream, "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len());
                    let end = if fault == Fault::Drops && answer % 3 != 0 { bytes.len() / 2 } else { bytes.len() };
                    if stream.write_all(&bytes[..end]).is_ok() {
                        count.fetch_add(end as u64, Ordering::Relaxed);
                    }
                });
            }
        });
        (url, sent)
    }

    struct Try {
        dir: PathBuf,
        data: Arc<Vec<u8>>,
        received: AtomicU64,
        cancel: AtomicBool,
    }

    impl Try {
        fn new(name: &str, size: u64) -> Self {
            let dir = std::env::temp_dir().join(format!("oxide_download_{name}_{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir, data: sample(size), received: AtomicU64::new(0), cancel: AtomicBool::new(false) }
        }

        fn run(&self, url: &str) -> Result<()> {
            self.run_with(url, 8)
        }

        fn run_with(&self, url: &str, connections: usize) -> Result<()> {
            let path = self.dir.join("setup.part");
            let size = self.data.len() as u64;
            Download { url, size, sha256: "sum", path: &path, received: &self.received, cancel: &self.cancel }.run_with(connections, Duration::from_millis(1))
        }

        fn assert_whole(&self) {
            assert!(std::fs::read(self.dir.join("setup.part")).unwrap() == *self.data, "the bytes are not those of the server");
            assert_eq!(self.received.load(Ordering::Relaxed), self.data.len() as u64);
            assert_eq!(received(&self.dir.join("setup.part"), self.data.len() as u64, "sum"), self.data.len() as u64);
        }
    }

    impl Drop for Try {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    #[test]
    fn a_file_comes_in_parts() {
        let try_ = Try::new("parts", PART * 3 + 12_345);
        try_.run(&server(try_.data.clone(), Fault::None).0).unwrap();
        try_.assert_whole();
    }

    #[test]
    fn a_connection_that_breaks_goes_on_from_its_last_byte() {
        let try_ = Try::new("drops", PART * 5 + 1);
        let (url, sent) = server(try_.data.clone(), Fault::Drops);
        try_.run(&url).unwrap();
        try_.assert_whole();
        assert!(sent.load(Ordering::Relaxed) < try_.data.len() as u64 * 11 / 10, "nothing is asked for twice");
    }

    #[test]
    fn a_server_without_parts_gives_the_whole_file() {
        let try_ = Try::new("whole", PART * 2 + 7);
        try_.run(&server(try_.data.clone(), Fault::NoRanges).0).unwrap();
        try_.assert_whole();
    }

    #[test]
    fn the_next_try_asks_only_for_what_is_missing() {
        let try_ = Try::new("again", PART * 12);
        // One at a time: the first that fails stops the others halfway, and how many were done would depend on the moment.
        assert!(try_.run_with(&server(try_.data.clone(), Fault::Dies(6)).0, 1).is_err());
        let (url, sent) = server(try_.data.clone(), Fault::None);
        try_.run(&url).unwrap();
        try_.assert_whole();
        assert_eq!(sent.load(Ordering::Relaxed), PART * 6);
    }

    #[test]
    fn a_whole_file_is_not_asked_for_again_until_its_parts_are_forgotten() {
        for fault in [Fault::None, Fault::NoRanges] {
            let try_ = Try::new("kept", PART + 5);
            try_.run(&server(try_.data.clone(), fault).0).unwrap();
            let (url, sent) = server(try_.data.clone(), fault);
            try_.run(&url).unwrap();
            try_.assert_whole();
            assert_eq!(sent.load(Ordering::Relaxed), 0);
        }
    }

    #[test]
    fn the_parts_of_a_file_that_is_gone_do_not_count() {
        let try_ = Try::new("stale", PART * 2);
        try_.run(&server(try_.data.clone(), Fault::None).0).unwrap();
        std::fs::remove_file(try_.dir.join("setup.part")).unwrap();
        // It stops before its first part: what is on the disk has the right size and no content.
        assert!(try_.run_with(&server(try_.data.clone(), Fault::Dies(0)).0, 1).is_err());
        assert_eq!(received(&try_.dir.join("setup.part"), PART * 2, "sum"), 0);
    }

    #[test]
    fn a_safe_address_does_not_lead_to_one_that_is_not() {
        let (url, _) = server(sample(10), Fault::None);
        let refused = agent("https://example.com/release.json", PART_TIMEOUT).get(&url).call();
        assert!(matches!(refused, Err(ureq::Error::RequireHttpsOnly(_))), "{refused:?}");
        assert!(agent(&url, PART_TIMEOUT).get(&url).call().is_ok(), "a server on this computer, to try things with");
    }

    #[test]
    fn a_cancel_stops_it() {
        let try_ = Try::new("cancel", PART * 4);
        try_.cancel.store(true, Ordering::Relaxed);
        let (url, sent) = server(try_.data.clone(), Fault::None);
        assert_eq!(try_.run(&url).unwrap_err().to_string(), "canceled");
        assert_eq!(sent.load(Ordering::Relaxed), 0);
    }
}
