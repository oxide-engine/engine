//! The game as a dedicated server: a program without a window that runs on a machine of the
//! developer, on Windows or on Linux (`docs/multiplayer.md`).
//!
//! It is the same game, built with `OXIDE_DEDICATED=1`: it opens a match when it starts and
//! asks for no graphics card and no sound card. The code of the game is not touched.
//!
//! For Linux it is compiled on Windows, with `cargo-zigbuild` (zig is the linker and the C
//! compiler, and brings the C library of Linux). The only two libraries of the system that
//! the crates want are for sound cards and gamepads, which a server does not have: empty
//! ones take their place ([`missing_libraries`]), so the program needs nothing installed.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use super::cargo::GamePackage;
use super::config::ProductInfo;

/// What is built.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// The game for who plays, on Windows.
    #[default]
    Game,
    /// A dedicated server for Windows.
    ServerWindows,
    /// A dedicated server for Linux.
    ServerLinux,
}

/// The oldest C library of Linux it runs with: Debian 10, Ubuntu 18.10, and what came after.
const GLIBC: &str = "2.28";

impl Kind {
    pub fn is_server(self) -> bool {
        self != Self::Game
    }

    /// The target of the compiler.
    pub fn target(self) -> &'static str {
        match self {
            Self::Game | Self::ServerWindows => super::cargo::TARGET,
            Self::ServerLinux => "x86_64-unknown-linux-gnu",
        }
    }

    /// As in the names of the folder and of the zip.
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Game => "win64",
            Self::ServerWindows => "server-win64",
            Self::ServerLinux => "server-linux64",
        }
    }

    /// What is built is called differently from the game. The assets too: a program looks for
    /// the archive that has its own name.
    pub fn product(self, mut product: ProductInfo) -> ProductInfo {
        if self.is_server() {
            product.executable.push_str("Server");
        }
        product
    }

    /// The file of the program, for a product of [`Self::product`].
    pub fn program(self, product: &ProductInfo) -> String {
        match self {
            Self::Game | Self::ServerWindows => format!("{}.exe", product.executable),
            Self::ServerLinux => product.executable.clone(),
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "game" => Some(Self::Game),
            "server" | "server-windows" | "server-win64" => Some(Self::ServerWindows),
            "server-linux" | "server-linux64" | "linux" => Some(Self::ServerLinux),
            _ => None,
        }
    }
}

fn quiet(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    oxide_devloop::cargo::no_console_window(&mut command);
    command
}

/// Checks that there is what compiling for Linux needs, and adds what `rustup` can.
pub fn prepare_linux(game: &GamePackage, step: &dyn Fn(&str)) -> anyhow::Result<()> {
    let has = |program: &str, arg: &str| quiet(program).arg(arg).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|status| status.success());
    if !has("zig", "version") {
        bail!("a server for Linux is compiled with zig, which is not installed: `winget install zig.zig`, then start again");
    }
    if !has("cargo-zigbuild", "--help") {
        bail!("a server for Linux is compiled with cargo-zigbuild, which is not installed: `cargo install cargo-zigbuild`");
    }
    // In the folder of the game: the toolchain is the one it says.
    let target = Kind::ServerLinux.target();
    let installed = quiet("rustup").current_dir(&game.dir).args(["target", "list", "--installed"]).output().context("rustup does not start")?;
    if !String::from_utf8_lossy(&installed.stdout).lines().any(|line| line.trim() == target) {
        step("downloading the standard library of Rust for Linux");
        let status = quiet("rustup").current_dir(&game.dir).args(["target", "add", target]).status().context("rustup does not start")?;
        if !status.success() {
            bail!("rustup could not add {target}");
        }
    }
    Ok(())
}

/// The target as `cargo zigbuild` wants it, with the C library.
pub fn zig_target() -> String {
    format!("{}.{GLIBC}", Kind::ServerLinux.target())
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    manifest_path: PathBuf,
}

/// The crates that only say what a library of the system has, and the library: `(crate, the
/// key of its `links`, the library)`.
const LIBRARIES: [(&str, &str, &str); 2] = [("alsa-sys", "alsa", "asound"), ("libudev-sys", "libudev", "udev")];

/// Makes the libraries that a server does not need, empty, in `work_dir`. Returns the
/// options of cargo that put them in place of the real ones.
pub fn missing_libraries(game: &GamePackage, work_dir: &Path) -> anyhow::Result<Vec<String>> {
    let output = quiet(super::cargo::cargo())
        .current_dir(&game.dir)
        .args(["metadata", "--format-version", "1", "--filter-platform", Kind::ServerLinux.target(), "--manifest-path"])
        .arg(&game.manifest_path)
        .stderr(Stdio::inherit())
        .output()
        .context("cannot start cargo metadata")?;
    if !output.status.success() {
        bail!("cargo metadata failed");
    }
    let meta: Metadata = serde_json::from_slice(&output.stdout).context("cannot read the output of cargo metadata")?;
    std::fs::create_dir_all(work_dir)?;
    let mut options = Vec::new();
    for (name, links, library) in LIBRARIES {
        let Some(package) = meta.packages.iter().find(|package| package.name == name) else { continue };
        let folder = package.manifest_path.parent().context("a crate without a folder")?.join("src");
        let mut functions = BTreeMap::new();
        read_functions(&folder, &mut functions)?;
        if functions.is_empty() {
            bail!("{name} has no functions in {}", folder.display());
        }
        let source = work_dir.join(format!("{library}.c"));
        let object = work_dir.join(format!("{library}.o"));
        let archive = work_dir.join(format!("lib{library}.a"));
        std::fs::write(&source, empty_library(&functions))?;
        let _ = std::fs::remove_file(&archive);
        run(quiet("zig").args(["cc", "-target", &format!("x86_64-linux-gnu.{GLIBC}"), "-c", "-O1", "-fPIC", "-w", "-o"]).arg(&object).arg(&source))?;
        run(quiet("zig").args(["ar", "rcs"]).arg(&archive).arg(&object))?;
        let key = format!("target.{}.{links}", Kind::ServerLinux.target());
        let folder = work_dir.display().to_string().replace('\\', "/");
        options.push(format!("{key}.rustc-link-lib=[\"static={library}\"]"));
        options.push(format!("{key}.rustc-link-search=[\"native={folder}\"]"));
    }
    Ok(options)
}

/// The program without what only a debugger reads, which is most of it, and that apart in
/// `symbols`.
pub fn split_symbols(built: &Path, program: &Path, symbols: &Path) -> anyhow::Result<()> {
    let _ = std::fs::remove_file(symbols);
    run(quiet("zig").args(["objcopy", "--strip-all", "--extract-to"]).arg(symbols).arg(built).arg(program))
}

fn run(command: &mut Command) -> anyhow::Result<()> {
    let output = command.output().context("zig does not start")?;
    if !output.status.success() {
        bail!("zig: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Returns {
    Nothing,
    Pointer,
    Number,
}

fn read_functions(folder: &Path, out: &mut BTreeMap<String, Returns>) -> anyhow::Result<()> {
    for entry in std::fs::read_dir(folder).with_context(|| format!("cannot read {}", folder.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            read_functions(&path, out)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.extend(functions_in(&std::fs::read_to_string(&path)?));
        }
    }
    Ok(())
}

/// The functions declared in an `extern` block: `pub fn name(...) -> type;`.
fn functions_in(text: &str) -> Vec<(String, Returns)> {
    let mut out = Vec::new();
    for declaration in text.split("pub fn ").skip(1) {
        let Some(end) = declaration.find([';', '{']) else { continue };
        if declaration.as_bytes()[end] != b';' {
            continue;
        }
        let declaration = &declaration[..end];
        let Some(open) = declaration.find('(') else { continue };
        // The parameters may have parentheses of their own (functions).
        let mut depth = 0;
        let Some(close) = declaration.char_indices().skip_while(|(at, _)| *at < open).find_map(|(at, letter)| {
            depth += match letter {
                '(' => 1,
                ')' => -1,
                _ => 0,
            };
            (depth == 0).then_some(at)
        }) else {
            continue;
        };
        let returns = match declaration[close + 1..].trim().strip_prefix("->").map(str::trim) {
            None | Some("()") => Returns::Nothing,
            Some(kind) if kind.starts_with('*') || kind.starts_with("Option") => Returns::Pointer,
            Some(_) => Returns::Number,
        };
        out.push((declaration[..open].trim().to_owned(), returns));
    }
    out
}

fn empty_library(functions: &BTreeMap<String, Returns>) -> String {
    let mut c = String::from("/* A dedicated server has no sound card and no gamepad: nobody calls these. */\n");
    for (name, returns) in functions {
        let _ = match returns {
            Returns::Nothing => writeln!(c, "void {name}(void) {{}}"),
            Returns::Pointer => writeln!(c, "void *{name}(void) {{ return (void *)0; }}"),
            // -ENODEV
            Returns::Number => writeln!(c, "long {name}(void) {{ return -19; }}"),
        };
    }
    c
}

/// The libraries that a program for Linux wants on the machine where it runs.
pub fn needed_libraries(program: &Path) -> anyhow::Result<Vec<String>> {
    use object::read::elf::{Dyn, ElfFile64, FileHeader, SectionHeader};
    let data = std::fs::read(program).with_context(|| format!("cannot read {}", program.display()))?;
    let elf: ElfFile64 = ElfFile64::parse(&*data).context("not a 64-bit ELF")?;
    let (endian, sections) = (elf.endian(), elf.elf_section_table());
    let _ = elf.elf_header().e_type(endian);
    let mut out = Vec::new();
    for section in sections.iter() {
        let Some((entries, link)) = section.dynamic(endian, &*data)? else { continue };
        let strings = sections.strings(endian, &*data, link)?;
        for entry in entries {
            if entry.d_tag(endian) == object::elf::DT_NEEDED.into() {
                out.push(String::from_utf8_lossy(entry.string(endian, strings)?).into_owned());
            }
        }
    }
    out.sort();
    Ok(out)
}

/// What every Linux has.
const OF_EVERY_LINUX: &[&str] = &["libc.so.6", "libm.so.6", "libdl.so.2", "libpthread.so.0", "librt.so.1", "libutil.so.1", "ld-linux-x86-64.so.2", "libgcc_s.so.1"];

pub fn is_of_every_linux(library: &str) -> bool {
    OF_EVERY_LINUX.contains(&library)
}

/// How to start it, for whoever puts it on a machine.
pub fn readme(kind: Kind, product: &ProductInfo) -> String {
    let program = kind.program(product);
    let (start, folder) = match kind {
        Kind::ServerLinux => (format!("./{program}"), format!("~/.local/share/{}", product.name)),
        _ => (program.clone(), format!("%LOCALAPPDATA%\\{}", product.name)),
    };
    let mut text = format!(
        "{name} {version}: dedicated server\n\n\
         Start it with\n\n    {start}\n\n\
         and players join with the address of this machine. It listens on UDP port 7777: open\n\
         it in the firewall, and in the router if the machine is behind one.\n\n\
         Options\n\n\
         \x20   --port <n>            another port\n\
         \x20   --max-players <n>     how many can play (8)\n\
         \x20   --password <text>     only who knows it gets in, and the connection is encrypted;\n\
         \x20                         OXIDE_PASSWORD in the environment does the same, and does not\n\
         \x20                         show in the list of the programs that run\n\
         \x20   --name <text>         how it is called in the list of servers of the game\n\
         \x20   --announce <address>  another server of the game, already online: this one tells it\n\
         \x20                         that it exists, and appears in the list of who asks there\n\
         \x20   --world <name>        keeps a world: opens it at the start, saves it every five\n\
         \x20                         minutes and when the server closes\n\
         \x20   --data <folder>       where worlds and logs are ({folder})\n\n\
         Ctrl+C closes it.\n",
        name = product.name,
        version = product.version,
    );
    if kind == Kind::ServerLinux {
        let _ = write!(
            text,
            "\nAlways on, started again by the machine (systemd). As root, in this folder:\n\n\
             \x20   mkdir -p /opt/{image} && cp -r . /opt/{image} && chmod +x /opt/{image}/{program}\n\
             \x20   cp {service} /etc/systemd/system/\n\
             \x20   systemctl enable --now {image}\n\
             \x20   journalctl -fu {image}          (what it says)\n\n\
             Its name and its password go in /etc/{image}.env, one on each line, before it starts:\n\n\
             \x20   OXIDE_SERVER_NAME=The name in the list\n\
             \x20   OXIDE_PASSWORD=only for friends\n\n\
             Or with Docker, in this folder:\n\n\
             \x20   docker build -t {image} .\n\
             \x20   docker run -d --restart always -p 7777:7777/udp -v {image}-data:/data {image}\n",
            image = short_name(product),
            service = service_file(product),
        );
    }
    text
}

/// What the server is called on a machine: `my-game-server`.
fn short_name(product: &ProductInfo) -> String {
    let mut name = String::new();
    for letter in product.executable.chars() {
        // `CampServer` is `camp-server`.
        if letter.is_uppercase() && name.chars().last().is_some_and(|last| last.is_ascii_lowercase()) {
            name.push('-');
        }
        name.push(if letter.is_ascii_alphanumeric() { letter.to_ascii_lowercase() } else { '-' });
    }
    name.trim_matches('-').to_owned()
}

pub fn service_file(product: &ProductInfo) -> String {
    format!("{}.service", short_name(product))
}

/// For a machine that keeps it always on: the world is saved when it stops, and is there when
/// it starts again.
pub fn service(product: &ProductInfo) -> String {
    let (program, short) = (Kind::ServerLinux.program(product), short_name(product));
    format!(
        "[Unit]\n\
         Description={name}: dedicated server\n\
         Wants=network-online.target\n\
         After=network-online.target\n\n\
         [Service]\n\
         WorkingDirectory=/opt/{short}\n\
         ExecStart=/opt/{short}/{program} --world world --data /var/lib/{short}\n\
         EnvironmentFile=-/etc/{short}.env\n\
         # A user of its own, that can write only its worlds.\n\
         DynamicUser=yes\n\
         StateDirectory={short}\n\
         Restart=always\n\
         RestartSec=3\n\
         TimeoutStopSec=30\n\n\
         [Install]\n\
         WantedBy=multi-user.target\n",
        name = product.name,
    )
}

/// For who wants the server in a container.
pub fn dockerfile(product: &ProductInfo) -> String {
    let program = Kind::ServerLinux.program(product);
    format!(
        "FROM debian:stable-slim\nCOPY . /server\nWORKDIR /server\nRUN chmod +x {program}\nVOLUME /data\nEXPOSE 7777/udp\nENTRYPOINT [\"./{program}\", \"--data\", \"/data\"]\nCMD [\"--world\", \"world\"]\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn functions_of_a_library() {
        let text = "
            extern \"C\" {
                pub fn snd_open(name: *const c_char, call: Option<unsafe extern \"C\" fn(a: c_int) -> c_int>) -> c_int;
                pub fn snd_close(pcm: *mut snd);
                pub fn snd_name(pcm: *mut snd) -> *const c_char;
            }
            pub fn helper() -> i32 { 3 }
        ";
        assert_eq!(
            functions_in(text),
            [("snd_open".to_owned(), Returns::Number), ("snd_close".to_owned(), Returns::Nothing), ("snd_name".to_owned(), Returns::Pointer)]
        );
        let c = empty_library(&functions_in(text).into_iter().collect());
        assert!(c.contains("void snd_close(void) {}") && c.contains("long snd_open(void)") && c.contains("void *snd_name(void)"));
    }

    #[test]
    fn names() {
        let game = ProductInfo::resolve(None, "my-game", "1.2.0");
        for (kind, program) in [(Kind::Game, "my-game.exe"), (Kind::ServerWindows, "my-gameServer.exe"), (Kind::ServerLinux, "my-gameServer")] {
            let product = kind.product(game.clone());
            assert_eq!(kind.program(&product), program);
            assert!(program.starts_with(&product.executable), "the archive of the assets has the name of the program");
            assert!(!kind.is_server() || readme(kind, &product).contains("--world"));
        }
        assert_eq!(Kind::parse("server-linux"), Some(Kind::ServerLinux));
        assert_eq!(Kind::parse("mac"), None);
        let server = Kind::ServerLinux.product(ProductInfo::resolve(None, "My Game", "1.0.0"));
        assert_eq!(service_file(&server), "my-game-server.service");
        let text = service(&server);
        assert!(text.contains(&format!("/{} --world world --data /var/lib/my-game-server", Kind::ServerLinux.program(&server))), "{text}");
        assert!(readme(Kind::ServerLinux, &server).contains("systemctl enable --now my-game-server"));
    }
}
