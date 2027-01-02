//! Every project setting as data: where it is in the project file (`.oxideprj`), its
//! section, title and description. The window draws from it, and the control API
//! (`project.settings`, `project.set`) reads and writes the same keys.

use anyhow::{Context as _, Result, bail, ensure};
use oxide_build::package::config::executable_name;
use oxide_build::package::icon;
use oxide_import::import::{DEFAULT_POINT_LIGHT_BUDGET, QUALITY_NAMES};
use oxide_project::{AssetKind, BuildConfiguration, Project, ProjectConfig};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// A page of the window, in the list on the left.
pub struct Section {
    pub id: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    /// One sentence under the title of the page.
    pub description: &'static str,
}

pub const SECTIONS: &[Section] = &[
    Section { id: "game", title: "Game", icon: "play", description: "How your game appears to who plays it: in Explorer, on the taskbar and in the properties of its file." },
    Section { id: "project", title: "Project", icon: "folder", description: "What happens when the project opens and when its game starts." },
    Section { id: "quality", title: "Quality", icon: "view-quality", description: "The console variables your game is drawn with, at every quality level and at each of them. They hold from the next time the game starts, and in the packaged game." },
    Section { id: "packaging", title: "Packaging", icon: "package", description: "Where the packaged game goes, and what its file is called." },
    Section { id: "import", title: "Import", icon: "import-settings", description: "How the assets of the whole project are imported. Each asset can have its own settings." },
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Text,
    Toggle,
    /// One of the values of [`choices`].
    Choice,
    /// A picture on disk; one outside the project is copied into it.
    Icon,
    /// A level of the project.
    Level,
    /// Console variables and their values: `name = value, name = value`.
    Variables,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Text => "text",
            Kind::Toggle => "toggle",
            Kind::Choice => "choice",
            Kind::Icon => "icon",
            Kind::Level => "level",
            Kind::Variables => "variables",
        }
    }
}

pub struct Setting {
    /// Its place in the project file: `<table>.<key>`.
    pub key: &'static str,
    pub section: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub kind: Kind,
}

pub const SETTINGS: &[Setting] = &[
    Setting { key: "package.icon", section: "game", title: "Icon", description: "A square PNG, 256×256 or larger: every size Windows needs is made from it. An ICO works too.", kind: Kind::Icon },
    Setting { key: "project.name", section: "game", title: "Name", description: "The name of the project and of the packaged game.", kind: Kind::Text },
    Setting { key: "package.version", section: "game", title: "Version", description: "Numbers with dots, such as 1.0.0.", kind: Kind::Text },
    Setting { key: "package.publisher", section: "game", title: "Publisher", description: "Who makes the game: you or your studio.", kind: Kind::Text },
    Setting { key: "package.description", section: "game", title: "Description", description: "One line. Windows shows it in the Task Manager.", kind: Kind::Text },
    Setting { key: "package.copyright", section: "game", title: "Copyright", description: "One line in the properties of the file.", kind: Kind::Text },
    Setting { key: "game.start_level", section: "project", title: "Start Level", description: "The level the game opens with when it runs on its own.", kind: Kind::Level },
    Setting {
        key: "game.compile_shaders_first",
        section: "project",
        title: "Compile Shaders First",
        description: "The game opens on a screen with its name and a progress bar, and shows the Start Level when its shaders are compiled: no stutters the first time something is seen. Off, that screen is up to your game.",
        kind: Kind::Toggle,
    },
    Setting { key: "project.show_readme_on_open", section: "project", title: "README on Open", description: "Show the project's README.md to who opens the project.", kind: Kind::Toggle },
    Setting {
        key: "game.profile",
        section: "project",
        title: "Build Configuration",
        description: "How the editor compiles this project's game, for everyone who works on it. By default each person's Editor Preferences decide.",
        kind: Kind::Choice,
    },
    Setting {
        key: "cvars",
        section: "quality",
        title: "Every Level",
        description: "Such as r.shadows.virtual_moving_error = 1, r.clouds.max_steps = 90. They hold at High and Ultra; Low and Medium can only make them lighter.",
        kind: Kind::Variables,
    },
    Setting { key: "scalability.low", section: "quality", title: "Low", description: "What this level gives in your game, whatever it gives by default and whatever Every Level says.", kind: Kind::Variables },
    Setting { key: "scalability.medium", section: "quality", title: "Medium", description: "The same at Medium.", kind: Kind::Variables },
    Setting { key: "scalability.high", section: "quality", title: "High", description: "The same at High, the level a game starts with.", kind: Kind::Variables },
    Setting { key: "scalability.ultra", section: "quality", title: "Ultra", description: "The same at Ultra.", kind: Kind::Variables },
    Setting { key: "package.output", section: "packaging", title: "Output Folder", description: "Where Package Project writes the game. A relative path starts from the project folder.", kind: Kind::Text },
    Setting { key: "package.executable", section: "packaging", title: "File Name", description: "The name of the .exe: letters, digits, - and _.", kind: Kind::Text },
    Setting { key: "import.quality", section: "import", title: "Texture Quality", description: "How carefully textures are compressed. Slower ones look a little better and take much longer.", kind: Kind::Choice },
    Setting { key: "import.max_texture_size", section: "import", title: "Max Texture Size", description: "Larger textures are reduced to this side. The files in Content stay as they are.", kind: Kind::Choice },
    Setting { key: "import.virtual_texture_size", section: "import", title: "Virtual Texture Size", description: "The textures of models and materials with at least the pixels of a square of this side are cut into tiles, and only the ones that are seen take video memory. Virtual Texture in the Import Settings of a texture comes first.", kind: Kind::Choice },
    Setting { key: "import.max_point_lights", section: "import", title: "Point Light Budget", description: "A model with more point lights than this has them merged into a grid.", kind: Kind::Choice },
];

pub fn section(id: &str) -> Option<&'static Section> {
    SECTIONS.iter().find(|section| section.id == id)
}

pub fn find(key: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|setting| setting.key == key)
}

/// The values of a [`Kind::Choice`], with their labels. `null` is the default.
pub fn choices(key: &str) -> Vec<(Value, &'static str)> {
    match key {
        "game.profile" => std::iter::once((Value::Null, "Each Person's Choice"))
            .chain(BuildConfiguration::ALL.map(|configuration| (json!(configuration.key()), configuration.label())))
            .collect(),
        "import.quality" => QUALITY_NAMES
            .iter()
            .map(|name| {
                let label = match *name {
                    "ultrafast" => "Ultra Fast",
                    "veryfast" => "Very Fast",
                    "fast" => "Fast",
                    "basic" => "Basic",
                    "slow" => "Slow",
                    "veryslow" => "Very Slow",
                    other => other,
                };
                (json!(name), label)
            })
            .collect(),
        "import.max_texture_size" => std::iter::once((Value::Null, "Source"))
            .chain([(json!(1024), "1024"), (json!(2048), "2048"), (json!(4096), "4096")])
            .collect(),
        "import.virtual_texture_size" => {
            vec![(json!(0), "Never"), (json!(2048), "2048"), (json!(4096), "4096"), (json!(8192), "8192"), (json!(16384), "16384")]
        }
        "import.max_point_lights" => vec![(json!(16), "16"), (json!(64), "64"), (json!(128), "128"), (json!(256), "256"), (json!(1024), "1024")],
        _ => Vec::new(),
    }
}

/// The table of a [`Kind::Variables`].
fn variables<'a>(key: &str, config: &'a ProjectConfig) -> Option<&'a toml::Table> {
    match key.split_once('.') {
        None if key == "cvars" => Some(&config.cvars),
        Some(("scalability", level)) => config.scalability.get(level),
        _ => None,
    }
}

/// What the project file says; `null` when it says nothing.
pub fn get(key: &str, config: &ProjectConfig) -> Value {
    if let Some(table) = variables(key, config) {
        return if table.is_empty() { Value::Null } else { json!(oxide_project::cvars::to_line(table)) };
    }
    let Some((table, name)) = key.split_once('.') else { return Value::Null };
    serde_json::to_value(config).ok().and_then(|config| config.get(table)?.get(name).cloned()).unwrap_or(Value::Null)
}

/// What a setting is worth when the project file does not say it.
pub fn default_value(key: &str, project: &Project) -> Value {
    let package = &project.config.package;
    match key {
        "package.version" => cargo_version(project).map_or(Value::Null, Value::from),
        "package.description" => json!(project.name()),
        "package.copyright" => package.publisher.as_ref().map_or(Value::Null, |publisher| json!(format!("© {publisher}"))),
        "package.executable" => json!(executable_name(project.name())),
        "package.output" => json!("Build"),
        "project.show_readme_on_open" | "game.compile_shaders_first" => json!(false),
        "import.quality" => json!("basic"),
        "import.max_point_lights" => json!(DEFAULT_POINT_LIGHT_BUDGET),
        "import.virtual_texture_size" => json!(oxide_import::virtual_textures::DEFAULT_VIRTUAL_TEXTURE_SIZE),
        _ => Value::Null,
    }
}

/// The version in the game's `Cargo.toml`, unless it comes from a workspace.
fn cargo_version(project: &Project) -> Option<String> {
    let text = std::fs::read_to_string(project.game_dir().ok()?.join("Cargo.toml")).ok()?;
    let manifest: toml::Table = toml::from_str(&text).ok()?;
    Some(manifest.get("package")?.get("version")?.as_str()?.to_owned())
}

/// The configuration with one setting changed, checked. `null` or an empty text put
/// the default back. An icon from outside the project is copied into it here.
pub fn changed(project: &Project, key: &str, value: &Value) -> Result<ProjectConfig> {
    let setting = find(key).with_context(|| format!("unknown project setting `{key}`: see project.settings"))?;
    let value = match value {
        Value::String(text) if text.trim().is_empty() => Value::Null,
        Value::String(text) => json!(text.trim()),
        // `value=1.0` on the command line is a number.
        Value::Number(number) if setting.kind == Kind::Text => json!(number.to_string()),
        other => other.clone(),
    };
    if setting.kind == Kind::Variables {
        let table = variables_of(&value).with_context(|| format!("wrong value for {key}"))?;
        let mut config = project.config.clone();
        match key.split_once('.') {
            Some((_, level)) => *config.scalability.get_mut(level).context("unknown quality level")? = table,
            None => config.cvars = table,
        }
        return Ok(config);
    }
    let value = check(project, setting, value)?;
    let (table, name) = key.split_once('.').context("a key is <table>.<key>")?;
    let mut json = serde_json::to_value(&project.config)?;
    let root = json.as_object_mut().context("the project file is a table")?;
    let table = root.entry(table).or_insert_with(|| json!({})).as_object_mut().context("not a table")?;
    if value.is_null() || value == default_value(key, project) {
        table.remove(name);
    } else {
        table.insert(name.to_owned(), value);
    }
    let mut config: ProjectConfig = serde_json::from_value(json).with_context(|| format!("wrong value for {key}"))?;
    // TOML dates do not survive JSON.
    config.cvars = project.config.cvars.clone();
    config.scalability = project.config.scalability.clone();
    Ok(config)
}

/// The variables of a line, or of an object `{ "name": value }` from the control API.
fn variables_of(value: &Value) -> Result<toml::Table> {
    use oxide_project::cvars::{checked_name, from_line};
    match value {
        Value::Null => Ok(toml::Table::new()),
        Value::String(line) => from_line(line),
        Value::Object(values) => values
            .iter()
            .map(|(name, value)| {
                let name = checked_name(name)?;
                let value = match value {
                    Value::Bool(on) => toml::Value::Boolean(*on),
                    Value::Number(number) => match number.as_i64() {
                        Some(whole) => toml::Value::Integer(whole),
                        None => toml::Value::Float(number.as_f64().context("not a number")?),
                    },
                    Value::String(text) => toml::Value::String(text.clone()),
                    other => bail!("{name} is a number, a text, true or false, not {other}"),
                };
                Ok((name, value))
            })
            .collect(),
        other => bail!("{other} is not `name = value, name = value`"),
    }
}

fn check(project: &Project, setting: &Setting, value: Value) -> Result<Value> {
    if value.is_null() {
        ensure!(setting.key != "project.name", "a project needs a name");
        return Ok(value);
    }
    if setting.kind == Kind::Choice {
        ensure!(
            choices(setting.key).iter().any(|(choice, _)| *choice == value) || value.as_u64().is_some_and(|number| number > 0 && setting.section == "import"),
            "{value} is not a value of {}",
            setting.key
        );
        return Ok(value);
    }
    if setting.kind == Kind::Toggle {
        ensure!(value.is_boolean(), "{} is true or false", setting.key);
        return Ok(value);
    }
    let text = value.as_str().with_context(|| format!("{} is a text", setting.key))?;
    ensure!(!text.contains(['\n', '\r', '\0']), "{} is one line", setting.key);
    Ok(match setting.key {
        "package.version" => {
            let numbers = text.split(['-', '+']).next().unwrap_or_default();
            let parts: Vec<&str> = numbers.split('.').collect();
            ensure!(
                parts.len() <= 4 && parts.iter().all(|part| part.parse::<u16>().is_ok()) && !text.contains(['/', '\\', ':', ' ']),
                "`{text}` is not a version: use numbers with dots, such as 1.0.0"
            );
            value
        }
        "package.executable" => {
            let name = text.strip_suffix(".exe").unwrap_or(text);
            ensure!(executable_name(name) == name, "`{name}` cannot be the name of the file: use letters, digits, - and _");
            json!(name)
        }
        "game.start_level" => {
            let level = text.replace('\\', "/");
            ensure!(AssetKind::from_path(&level) == Some(AssetKind::Scene), "{level} is not a level (.scn.ron)");
            ensure!(project.content_dir().join(&level).is_file(), "{level} is not in the Content folder");
            json!(level)
        }
        "package.icon" => json!(icon_in_project(&project.root, Path::new(text))?),
        _ => value,
    })
}

/// The path of the icon in the project file, with `/`. A picture outside the project
/// folder is copied next to the project file, or the project would lose it elsewhere.
fn icon_in_project(root: &Path, picture: &Path) -> Result<String> {
    let known = picture.extension().is_some_and(|extension| icon::EXTENSIONS.iter().any(|known| extension.eq_ignore_ascii_case(known)));
    ensure!(known, "{} cannot be an icon: use a PNG, an ICO or a JPEG", picture.display());
    let full = root.join(picture);
    icon::load(&full)?;
    let (root, full) = (dunce(root)?, dunce(&full)?);
    if let Ok(relative) = full.strip_prefix(&root) {
        return Ok(relative.to_string_lossy().replace('\\', "/"));
    }
    let bytes = std::fs::read(&full)?;
    let (stem, extension) = (full.file_stem().unwrap_or_default().to_string_lossy(), full.extension().unwrap_or_default().to_string_lossy());
    for number in 1..100 {
        let name = if number == 1 { format!("{stem}.{extension}") } else { format!("{stem}-{number}.{extension}") };
        let copy = root.join(&name);
        // A file of the project with the same name stays, unless it is this picture.
        if copy.exists() {
            if std::fs::read(&copy).is_ok_and(|existing| existing == bytes) {
                return Ok(name);
            }
            continue;
        }
        std::fs::write(&copy, &bytes).with_context(|| format!("cannot copy the icon to {}", copy.display()))?;
        return Ok(name);
    }
    bail!("cannot copy {} into the project: too many files with that name", full.display())
}

/// The real path, to compare folders whatever the case and the links.
fn dunce(path: &Path) -> Result<PathBuf> {
    std::fs::canonicalize(path).with_context(|| format!("cannot find {}", path.display()))
}

/// A setting for the control API.
pub fn describe(setting: &Setting, project: &Project) -> Value {
    let mut json = json!({
        "key": setting.key,
        "section": setting.section,
        "title": setting.title,
        "description": setting.description,
        "kind": setting.kind.name(),
        "value": get(setting.key, &project.config),
        "default": default_value(setting.key, project),
    });
    if setting.kind == Kind::Choice {
        json["choices"] = choices(setting.key).into_iter().map(|(value, _)| value).collect();
    }
    json
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(side: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(side, side).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn settings_are_written_checked_and_put_back() {
        let base = std::env::temp_dir().join(format!("oxide_project_settings_{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let mut project = Project::create(&base.join("game"), "My Game").unwrap();
        project.config.cvars.insert("r.x".into(), true.into());
        project.config.scalability.low.insert("r.x".into(), false.into());
        std::fs::write(project.root.join("Cargo.toml"), "[package]\nname = \"my_game\"\nversion = \"0.3.0\"\n").unwrap();

        // Every key is in the file format: it takes a value and gives it back.
        for (key, value) in [
            ("project.name", json!("Other")),
            ("package.version", json!("1.2.0")),
            ("package.publisher", json!("Studio")),
            ("package.description", json!("A game")),
            ("package.copyright", json!("© me")),
            ("project.show_readme_on_open", json!(true)),
            ("game.profile", json!("release")),
            ("package.output", json!("../out")),
            ("package.executable", json!("other")),
            ("import.quality", json!("fast")),
            ("import.max_texture_size", json!(2048)),
            ("import.virtual_texture_size", json!(4096)),
            ("import.max_point_lights", json!(64)),
        ] {
            let config = changed(&project, key, &value).unwrap_or_else(|error| panic!("{key}: {error:#}"));
            assert_eq!(get(key, &config), value, "{key}");
            assert_eq!(config.cvars, project.config.cvars);
            assert_eq!(config.scalability, project.config.scalability);
            let back = changed(&Project { config, ..project.clone() }, key, &Value::Null);
            match key {
                "project.name" => assert!(back.is_err()),
                "package.output" => assert_eq!(back.unwrap().package.output, "Build"),
                _ => assert_eq!(back.unwrap(), project.config, "{key}"),
            }
        }
        assert_eq!(default_value("package.version", &project), json!("0.3.0"));
        assert_eq!(default_value("package.executable", &project), json!("MyGame"));
        for (key, value) in [
            ("package.version", json!("one")),
            ("package.executable", json!("a b")),
            ("import.quality", json!("best")),
            ("game.start_level", json!("levels/none.scn.ron")),
            ("project.name", json!("  ")),
            ("project.show_readme_on_open", json!("yes")),
            ("nothing.here", json!(1)),
        ] {
            assert!(changed(&project, key, &value).is_err(), "{key} = {value}");
        }

        // The icon: inside the project it stays where it is, from outside it is copied.
        std::fs::write(project.content_dir().join("icon.png"), png(64)).unwrap();
        assert_eq!(changed(&project, "package.icon", &json!("Content/icon.png")).unwrap().package.icon.as_deref(), Some("Content/icon.png"));
        let outside = base.join("icon.png");
        std::fs::write(&outside, png(32)).unwrap();
        std::fs::write(project.root.join("icon.png"), "mine").unwrap();
        let copied = || changed(&project, "package.icon", &json!(outside.display().to_string())).unwrap().package.icon;
        assert_eq!(copied().as_deref(), Some("icon-2.png"));
        assert_eq!(copied().as_deref(), Some("icon-2.png"), "the same picture is not copied twice");
        assert_eq!(std::fs::read(project.root.join("icon.png")).unwrap(), b"mine");
        std::fs::write(base.join("text.png"), "no picture").unwrap();
        assert!(changed(&project, "package.icon", &json!(base.join("text.png").display().to_string())).is_err());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_variables_of_a_level_are_a_line_or_an_object() {
        let base = std::env::temp_dir().join(format!("oxide_project_variables_{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        let mut project = Project::create(&base, "My Game").unwrap();
        for key in ["cvars", "scalability.low", "scalability.medium", "scalability.high", "scalability.ultra"] {
            assert_eq!(get(key, &project.config), Value::Null);
            let typed = changed(&project, key, &json!("r.b = Low, r.a = 1.5")).unwrap();
            assert_eq!(get(key, &typed), json!("r.a = 1.5, r.b = \"Low\""), "{key}");
            assert_eq!(changed(&project, key, &json!({ "r.a": 1.5, "r.b": "Low" })).unwrap(), typed);
            assert!(changed(&project, key, &json!("nonsense")).is_err() && changed(&project, key, &json!({ "r.a": [1] })).is_err());
            project.config = typed;
        }
        // The file says the same, and putting one back leaves the others.
        project.save().unwrap();
        let read = Project::open(&base).unwrap();
        assert_eq!(read.config, project.config);
        let back = changed(&read, "scalability.high", &Value::Null).unwrap();
        assert!(back.scalability.high.is_empty() && !back.scalability.ultra.is_empty() && !back.cvars.is_empty());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn every_setting_has_its_section() {
        for setting in SETTINGS {
            assert!(section(setting.section).is_some(), "{}", setting.key);
            assert_eq!(setting.kind == Kind::Choice, !choices(setting.key).is_empty(), "{}", setting.key);
        }
    }
}
