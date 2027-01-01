use std::fs;

use settings::{Color, CursorStyle, Settings, SettingsFile, TEMPLATE};

fn file() -> (tempfile::TempDir, SettingsFile) {
    let folder = tempfile::tempdir().unwrap();
    // The app's own folder may not exist yet either.
    let file = SettingsFile::at(folder.path().join("sabot").join("settings.toml"));
    (folder, file)
}

fn with(text: &str) -> (tempfile::TempDir, SettingsFile) {
    let (folder, file) = file();
    fs::create_dir_all(file.path().parent().unwrap()).unwrap();
    fs::write(file.path(), text).unwrap();
    (folder, file)
}

#[test]
fn settings_survive_a_restart_and_are_readable() {
    let (_folder, file) = file();
    assert_eq!(file.read(), Ok(Settings::default()));
    let changed = file.change(|settings| {
        settings.terminal.font = "Consolas".into();
        settings.terminal.font_size = 15.;
        settings.terminal.cursor = CursorStyle::Bar;
        settings.log.every_connection = true;
        settings.terminal.colors.red = Some(Color { r: 255, g: 0, b: 1 });
    });
    let read = SettingsFile::at(file.path().into()).read().unwrap();
    assert_eq!(changed.unwrap(), read);
    assert_eq!(read.terminal.font, "Consolas");

    let text = fs::read_to_string(file.path()).unwrap();
    for line in [
        "font = \"Consolas\"",
        "font_size = 15.0",
        "cursor = \"bar\"",
        "every_connection = true",
        "red = \"#ff0001\"",
    ] {
        assert!(text.lines().any(|found| found == line), "{line}\n{text}");
    }
    let others = fs::read_dir(file.path().parent().unwrap()).unwrap();
    assert_eq!(others.count(), 1, "a temporary file was left behind");
}

#[test]
fn a_change_keeps_what_the_user_wrote() {
    let text = "# mine\n[terminal]\ncursor = \"bar\"   # thin\n\n# big\nfont_size  =  15 # px\n";
    let (_folder, file) = with(text);
    file.change(|settings| settings.terminal.font_size = 16.)
        .unwrap();
    let expected = text.replace("15 #", "16.0 #");
    assert_eq!(fs::read_to_string(file.path()).unwrap(), expected);

    // Back to what the theme has.
    let (_folder, file) =
        with("terminal = { colors = { red = \"#ff0000\", blue = \"#0000ff\" } }\n");
    file.change(|settings| settings.terminal.colors.red = None)
        .unwrap();
    let text = fs::read_to_string(file.path()).unwrap();
    assert!(!text.contains("red") && text.contains("blue"), "{text}");
}

#[test]
fn a_mistake_is_named_and_never_overwritten() {
    for (text, line, what) in [
        (
            "[terminal]\nfont_size = 13\nfont_size = 14\n",
            3,
            "duplicate",
        ),
        ("[terminal]\n\nfont_size = 500\n", 3, "from 6 to 72"),
        ("[terminal]\nline_height = 0.2\n", 2, "from 1 to 3"),
        ("[terminal]\nfnt = \"Consolas\"\n", 2, "fnt"),
        ("[terminal]\nfont = \"Consolas\n", 2, ""),
        ("[terminal]\ncursor = \"blok\"\n", 2, "blok"),
        ("[terminal]\nname = \"\"\n", 2, "vt220"),
        ("[keys]\nbackspace = 8\n", 2, ""),
        ("[terminal.colors]\nred = \"red\"\n", 2, "not a color"),
        ("[terminal.colors]\nred = \"#+12345\"\n", 2, "not a color"),
        ("[paste]\nline_delay_ms = 90000\n", 2, "from 0 to 60000"),
        ("[paste]\nline_delay_ms = -1\n", 2, "from 0 to 60000"),
        ("[terminl]\n", 1, "terminl"),
    ] {
        let (_folder, file) = with(text);
        let error = file.read().unwrap_err();
        let place = format!("settings.toml, line {line}: ");
        assert!(error.starts_with(&place) && error.contains(what), "{error}");
        assert!(!error.contains('\n'), "{error}");
        assert!(
            file.change(|settings| settings.terminal.font_size = 20.)
                .is_err()
        );
        file.create().unwrap();
        assert_eq!(fs::read_to_string(file.path()).unwrap(), text);
    }
}

#[test]
fn a_new_file_lists_every_setting_with_its_default() {
    let (_folder, file) = file();
    file.create().unwrap();
    assert_eq!(file.read(), Ok(Settings::default()));

    let on: String = TEMPLATE
        .lines()
        .map(|line| match line.strip_prefix("# ") {
            Some(setting) if setting.contains(" = ") => format!("{setting}\n"),
            _ => format!("{line}\n"),
        })
        .collect();
    let (_folder, file) = with(&on);
    let mut settings = file.read().unwrap();
    assert!(settings.terminal.colors.named().iter().all(Option::is_some));
    settings.terminal.colors = Default::default();
    assert_eq!(settings, Settings::default());
}

#[test]
fn log_names_hold_only_known_variables() {
    let (_folder, file) = with("[log]\nfile_name = \"{folder}/{session} a}\"\n");
    assert_eq!(file.read().unwrap().log.file_name, "{folder}/{session} a}");
    for name in ["", " ", "{host}", "{date", "{{date}}", "{Date}"] {
        let (_folder, file) = with(&format!("[log]\nfile_name = \"{name}\"\n"));
        let error = file.read().unwrap_err();
        assert!(
            error.starts_with("settings.toml, line 2: file_name can"),
            "{error}"
        );
    }
}

#[test]
fn reads_files_from_windows_editors() {
    let (_folder, file) = with("\u{feff}[terminal]\r\nfont_size = 15\r\n");
    assert_eq!(file.read().unwrap().terminal.font_size, 15.);
}

#[cfg(unix)]
#[test]
fn a_linked_file_stays_a_link() {
    let (folder, real) = with("");
    let link = SettingsFile::at(folder.path().join("link.toml"));
    std::os::unix::fs::symlink(real.path(), link.path()).unwrap();
    link.change(|settings| settings.terminal.font_size = 15.)
        .unwrap();
    assert!(link.path().is_symlink());
    assert_eq!(real.read().unwrap().terminal.font_size, 15.);
}
