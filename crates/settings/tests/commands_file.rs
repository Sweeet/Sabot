//! The command library and its file.

use std::fs;

use settings::{
    ButtonPlace, ButtonSet, Does, Key, Library, LibraryFile, Mark, SavedCommand, SetButton,
};

fn file(text: Option<&str>) -> (tempfile::TempDir, LibraryFile) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("commands.toml");
    if let Some(text) = text {
        fs::write(&path, text).unwrap();
    }
    (folder, LibraryFile::at(path))
}

const WRITTEN: &str = r#"# Mine.
[[command]]
id = "a" # first
name = "One"
send = 'show {ask:Port}\r'
enter = false
key = "f5"

[[command]]
id = "b"
name = "Two"
action = "reconnect"

[[set]]
id = "lab"
name = "Lab"
buttons = ["a", { name = "More", color = "green", commands = ["b"] }]
"#;

#[test]
fn a_new_file_starts_with_the_starter_sets() {
    let (_folder, file) = file(None);
    let starter = file.read().unwrap();
    assert_eq!(starter.default_set().unwrap().name, "General");
    assert!(!file.path().exists());
    // Nothing that ships is out of reach.
    assert_eq!(starter.without_button().count(), 0);

    let changed = file.change(|all| all.remove_command("reconnect")).unwrap();
    assert_eq!(file.read().unwrap(), changed);
    assert_eq!(changed.commands.len(), starter.commands.len() - 1);
    assert_eq!(changed.sets.len(), starter.sets.len());
    let text = fs::read_to_string(file.path()).unwrap();
    assert!(text.starts_with("# Saved commands"), "{text}");
}

#[test]
fn a_change_touches_only_its_entry() {
    let (_folder, file) = file(Some(WRITTEN));
    let new = SavedCommand {
        id: "c".into(),
        name: "Three".into(),
        does: Does::Send {
            text: r"reload\p".into(),
            enter: true,
        },
        color: Mark::Yellow,
        confirm: true,
        key: Some("ctrl-alt-r".parse::<Key>().unwrap()),
        key_everywhere: true,
    };
    let add = |all: &mut Library| {
        all.put_command(new.clone());
        all.change_set("lab", |set| {
            let button = SetButton::Command("c".into());
            assert!(set.insert(
                button,
                ButtonPlace {
                    list: Some(1),
                    index: 9
                }
            ));
            // Something else may have deleted it.
            set.buttons.push(SetButton::Command("gone".into()));
        });
        all.put_set(ButtonSet {
            id: "new".into(),
            name: "New".into(),
            buttons: all.set("lab").unwrap().buttons.clone(),
            ..ButtonSet::default()
        });
    };
    let changed = file.change(add).unwrap();
    assert_eq!(file.read().unwrap(), changed);
    assert_eq!(changed.command("c"), Some(&new));
    assert_eq!(changed.sets[0].buttons.len(), 2);
    let text = fs::read_to_string(file.path()).unwrap();
    let (before, _) = WRITTEN.split_once("buttons").unwrap();
    for kept in before.split("\n\n") {
        assert!(text.contains(kept), "{text}");
    }

    let back = file.change(|all| {
        all.remove_command("c");
        all.remove_set("new");
    });
    assert_eq!(back.unwrap(), self::file(Some(WRITTEN)).1.read().unwrap());
}

#[test]
fn mistakes_name_what_is_wrong() {
    for (old, new, expected) in [
        ("name = \"One\"", "name = \" \"", "has no name"),
        ("id = \"b\"", "id = \"a\"", "twice"),
        (
            "commands = [\"b\"]",
            "commands = [\"x\"]",
            "no command has that id",
        ),
        ("name = \"More\", ", "", "a button is the id"),
        ("enter = false", "entre = false", "line 6: unknown field"),
        (r"{ask:Port}\r", r"{ask:Port}\q", "in \"One\", a backslash"),
        ("\"f5\"", "\"x\"", "needed for typing"),
        ("action = \"reconnect\"", "", "needs either send or action"),
        (
            "action = \"reconnect\"",
            "action = \"reconnect\"\nconfirm = true",
            "can't have confirm",
        ),
    ] {
        let written = WRITTEN.replace(old, new);
        assert_ne!(written, WRITTEN);
        let (_folder, file) = file(Some(&written));
        let error = file.read().unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert_eq!(
            file.change(|all| all.remove_command("a")).unwrap_err(),
            error
        );
        assert_eq!(fs::read_to_string(file.path()).unwrap(), written);
    }
}
