use std::fs;

use settings::{
    Folder, Protocol, SavedSession, SavedStep, SessionSettings, Sessions, SessionsFile, Template,
    new_id,
};

const WRITTEN: &str = r#"# Mine.
[[folder]]
id = "lab"
name = "Lab" # the small one

[[session]]
id = "a"
name = "lab-rtr-01"
folder = "rack"
address = "192.0.2.1"
user = "admin"   # shared

[[folder]]
id = "rack"
name = "Rack 2"
parent = "lab"

# By hand.
[[session]]
id = "b"
name = "Console"
protocol = "serial"
address = "COM3"
baud_rate = 115200
"#;

fn file(text: Option<&str>) -> (tempfile::TempDir, SessionsFile) {
    let folder = tempfile::tempdir().unwrap();
    let file = SessionsFile::at(folder.path().join("new").join("sessions.toml"));
    if let Some(text) = text {
        fs::create_dir_all(file.path().parent().unwrap()).unwrap();
        fs::write(file.path(), text).unwrap();
    }
    (folder, file)
}

fn session(id: &str, folder: Option<&str>) -> SavedSession {
    SavedSession {
        id: id.into(),
        name: format!("device {id}"),
        folder: folder.map(Into::into),
        address: "192.0.2.9".into(),
        ..SavedSession::default()
    }
}

#[test]
fn starts_empty_and_keeps_what_is_saved() {
    let (_folder, file) = file(None);
    assert_eq!(file.read().unwrap(), Sessions::default());
    let saved = SavedSession {
        notes: "First line\n\"second\" # line".into(),
        settings: SessionSettings {
            protocol: Some(Protocol::Telnet),
            port: Some(3083),
            forwards: Some(vec!["8443 to 192.0.2.1:443".parse().unwrap()]),
            ..SessionSettings::default()
        },
        ..session("x", Some("f"))
    };
    let folder = Folder {
        id: "f".into(),
        name: "Lab".into(),
        ..Folder::default()
    };
    let add = |sessions: &mut Sessions| {
        assert!(sessions.put_folder(folder.clone()));
        sessions.put_session(saved.clone());
    };
    let all = file.change(add).unwrap();
    assert_eq!(all.session("x"), Some(&saved));
    assert_eq!(file.read().unwrap(), all);
    let text = fs::read_to_string(file.path()).unwrap();
    assert!(text.starts_with("# Saved sessions"), "{text}");
    assert!(
        text.contains(r#"forwards = ["8443 to 192.0.2.1:443"]"#),
        "{text}"
    );
    // Only what was chosen is there.
    assert!(!text.contains("baud_rate"), "{text}");
}

#[test]
fn a_change_touches_only_its_entry() {
    let (_folder, file) = file(Some(WRITTEN));
    file.change(|sessions| {
        let mut session = sessions.session("a").unwrap().clone();
        session.settings.user = Some("ops".into());
        session.folder = None;
        sessions.put_session(session);
        sessions.put_session(self::session("c", Some("lab")));
    })
    .unwrap();
    let expected = WRITTEN
        .replace("\"admin\"", "\"ops\"")
        .replace("folder = \"rack\"\n", "")
        + "\n[[session]]\nid = \"c\"\nname = \"device c\"\nfolder = \"lab\"\naddress = \"192.0.2.9\"\n";
    assert_eq!(fs::read_to_string(file.path()).unwrap(), expected);

    file.change(|sessions| sessions.remove("lab")).unwrap();
    let text = fs::read_to_string(file.path()).unwrap();
    assert!(text.contains("# By hand."), "{text}");
    let left = file.read().unwrap();
    assert_eq!(left.folders, []);
    let ids: Vec<_> = left.sessions.iter().map(|session| &*session.id).collect();
    assert_eq!(ids, ["a", "b"]);
}

#[test]
fn lists_can_be_written_on_one_line() {
    let text = r#"session = [{ id = "a", name = "One", address = "192.0.2.1" }]"#;
    let (_folder, file) = file(Some(text));
    file.change(|sessions| sessions.put_session(session("b", None)))
        .unwrap();
    assert_eq!(file.read().unwrap().sessions.len(), 2);
}

#[test]
fn a_file_with_a_mistake_is_left_alone() {
    let edit = |from: &str, to: &str| WRITTEN.replacen(from, to, 1);
    for (text, expected) in [
        (edit("name = \"Lab\"", "name = Lab"), "line 4"),
        (edit("115200", "1"), "baud_rate must be a number"),
        (edit("baud_rate", "baud"), "unknown setting, \"baud\""),
        (edit("parent", "color"), "\"Rack 2\" has an unknown setting"),
        (
            edit("parent = \"lab\"", "font_size = 1"),
            "font_size must be",
        ),
        (edit("\"serial\"", "\"modem\""), "modem"),
        (
            edit("baud_rate = 115200", "forwards = [\"8443\"]"),
            "a forward is written like",
        ),
        (
            edit("id = \"b\"", "id = \"rack\""),
            "\"rack\" is there twice",
        ),
        (
            edit("parent = \"lab\"", "parent = \"rack\""),
            "inside itself",
        ),
        (
            edit("parent = \"lab\"", "parent = \"no\""),
            "which isn't there",
        ),
        (
            edit("folder = \"rack\"", "folder = \"no\""),
            "which isn't there",
        ),
        (edit("\"Console\"", "\"\""), "has no name"),
    ] {
        let (_folder, file) = file(Some(&text));
        let error = file.read().unwrap_err();
        assert!(error.starts_with("sessions.toml"), "{error}");
        assert!(error.contains(expected), "{error}");
        assert_eq!(file.change(|sessions| sessions.remove("a")), Err(error));
        assert_eq!(fs::read_to_string(file.path()).unwrap(), text);
    }
}

#[test]
fn folders_never_end_up_inside_themselves() {
    let (_folder, file) = file(Some(WRITTEN));
    let mut sessions = file.read().unwrap();
    assert!(!sessions.move_to("lab", Some("rack")));
    assert!(!sessions.move_to("lab", Some("lab")));
    assert!(!sessions.move_to("a", Some("no")));
    assert_eq!(sessions, file.read().unwrap());
    assert_eq!(sessions.path("rack"), ["Lab", "Rack 2"]);
    assert_eq!((sessions.count_in("lab"), sessions.count_in("no")), (1, 0));

    assert!(sessions.move_to("b", Some("lab")));
    assert!(sessions.move_to("rack", None));
    assert_eq!(
        (sessions.count_in("lab"), sessions.count_in("rack")),
        (1, 1)
    );
}

#[test]
fn changes_from_two_places_are_both_kept() {
    let (_folder, file) = file(None);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let id = new_id();
                file.change(|sessions| sessions.put_session(session(&id, None)))
                    .unwrap();
            });
        }
    });
    assert_eq!(file.read().unwrap().sessions.len(), 8);
}

#[test]
fn logon_steps_stay_on_their_line() {
    let (_folder, file) = file(Some(WRITTEN));
    let step = |wait_for: &str, send: &str| SavedStep {
        wait_for: wait_for.into(),
        send: send.into(),
        ..SavedStep::default()
    };
    let steps = vec![
        step("{prompt}", "enable\r"),
        SavedStep {
            credential: Some("c".into()),
            seconds: Some(30),
            ..step("Password:", "{password}\r")
        },
    ];
    for id in ["a", "new"] {
        let change = |sessions: &mut Sessions| {
            let mut session = match sessions.session(id) {
                Some(session) => session.clone(),
                None => session(id, None),
            };
            session.settings.logon_steps = Some(steps.clone());
            sessions.put_session(session);
        };
        file.change(change).unwrap();
        let all = file.read().unwrap();
        let read = &all.session(id).unwrap().settings.logon_steps;
        assert_eq!(read.as_ref(), Some(&steps));
        assert_eq!(
            (all.count_using("c"), all.count_using("d")),
            ((1, 0), (0, 0))
        );
        file.change(|sessions| {
            let mut session = sessions.session(id).unwrap().clone();
            session.settings.logon_steps.as_mut().unwrap().truncate(1);
            sessions.put_session(session);
        })
        .unwrap();
    }
    let text = fs::read_to_string(file.path()).unwrap();
    let line = r#"logon_steps = [{ wait_for = "{prompt}", send = "enable\r" }]"#;
    assert_eq!(text.matches(line).count(), 2, "{text}");
}

#[test]
fn jump_hosts_never_lead_back() {
    let through = |id: &str, folder: Option<&str>, jump_host: Option<&str>| SavedSession {
        settings: SessionSettings {
            jump_host: jump_host.map(Into::into),
            ..SessionSettings::default()
        },
        ..session(id, folder)
    };
    let (_folder, file) = file(None);
    let put = |session: SavedSession| file.change(|all| all.put_session(session));
    put(through("a", None, None)).unwrap();
    put(through("b", None, Some("a"))).unwrap();
    put(through("c", None, Some("b"))).unwrap();
    for (id, jump_host) in [("a", "c"), ("a", "a"), ("b", "c")] {
        let error = put(through(id, None, Some(jump_host))).unwrap_err();
        assert!(error.contains("lead back to it"), "{error}");
    }
    // One that was deleted is found out while connecting.
    put(through("d", None, Some("gone"))).unwrap();

    // A folder's jump host can be in the folder, and can go through another one there.
    let mut all = file.read().unwrap();
    all.put_folder(Folder {
        id: "lab".into(),
        name: "Lab".into(),
        settings: through("", None, Some("c")).settings,
        ..Folder::default()
    });
    for (id, jump_host) in [("a", None), ("b", Some("a")), ("c", Some("b")), ("e", None)] {
        all.put_session(through(id, Some("lab"), jump_host));
    }
    all.put_session(through("f", Some("lab"), Some("")));
    let jump_host = |id: &str| all.jump_host_of(all.session(id).unwrap());
    assert_eq!(jump_host("e"), Some("c"));
    assert_eq!(jump_host("c"), Some("b"));
    assert_eq!(jump_host("b"), Some("a"));
    assert_eq!(jump_host("a"), None);
    assert_eq!(jump_host("f"), None);
    assert_eq!(jump_host("d"), Some("gone"));
    let mut left = all.clone();
    left.remove("c");
    // "a" too: it was on the way to "c", and now the folder's jump host counts for it.
    assert_eq!(left.count_cut_off(&all), (2, 0));
    left.put_template(all.template_from(all.session("e").unwrap()));
    assert_eq!(left.count_cut_off(&all), (2, 1));
    left.remove("a");
    assert_eq!(left.count_cut_off(&all), (2, 1));
}

#[test]
fn templates_are_kept_apart_from_sessions() {
    let (_folder, file) = file(Some(WRITTEN));
    let template = |id: &str| Template {
        id: id.into(),
        name: format!("template {id}"),
        settings: SessionSettings {
            protocol: Some(Protocol::Telnet),
            ..SessionSettings::default()
        },
        ..Template::default()
    };
    assert_eq!(file.read().unwrap().default_template().name, "Default");
    let all = file
        .change(|all| {
            all.put_template(template("x"));
            all.put_template(template("y"));
            all.use_by_default(Some("x"));
            all.use_by_default(Some("y"));
        })
        .unwrap();
    assert_eq!(file.read().unwrap(), all);
    assert_eq!(all.default_template().id, "y");
    assert_eq!(all.built_in_template().name, "Built-in");
    let text = fs::read_to_string(file.path()).unwrap();
    assert!(text.starts_with(WRITTEN), "{text}");
    let written = "[[template]]\nid = \"y\"\nname = \"template y\"\ndefault = true\n\
                   protocol = \"telnet\"\n";
    assert!(text.ends_with(written), "{text}");
    // An export is only about sessions.
    assert!(all.part(None).templates.is_empty());

    let both = text.replace("name = \"template x\"\n", "name = \"x\"\ndefault = true\n");
    fs::write(file.path(), both).unwrap();
    assert!(file.read().unwrap_err().contains("more than one template"));
    fs::write(
        file.path(),
        text.replace("name = \"template x\"", "folder = \"lab\""),
    )
    .unwrap();
    assert!(file.read().is_err());
}

#[test]
fn a_template_is_a_session_without_its_folder() {
    let mut all = Sessions::default();
    let step = |credential: Option<&str>| SavedStep {
        send: "{password}\r".into(),
        credential: credential.map(Into::into),
        ..SavedStep::default()
    };
    all.put_folder(Folder {
        id: "lab".into(),
        name: "Lab".into(),
        settings: SessionSettings {
            protocol: Some(Protocol::Telnet),
            port: Some(3083),
            credential: Some("login".into()),
            logon_steps: Some(vec![step(None), step(Some("other"))]),
            ..SessionSettings::default()
        },
        ..Folder::default()
    });
    let mut original = session("a", Some("lab"));
    original.settings.user = Some("noc".into());
    all.put_session(original);

    let template = all.template_from(all.session("a").unwrap());
    assert_eq!(template.settings.port, Some(3083));
    assert_eq!(template.settings.user.as_deref(), Some("noc"));
    assert!(template.has_login());
    let without = template.clone().without_logins();
    assert!(!without.has_login());
    let steps = without.settings.logon_steps.unwrap();
    assert_eq!(steps, [step(None), step(Some(""))]);

    // In the same folder, only what differs is left. In another place, all of it is.
    let mut saved = SavedSession {
        settings: template.settings.clone(),
        ..session("b", Some("lab"))
    };
    saved.settings.port = Some(3084);
    all.leave_to_folder(&mut saved);
    let expected = SessionSettings {
        port: Some(3084),
        user: Some("noc".into()),
        ..SessionSettings::default()
    };
    assert_eq!(saved.settings, expected);
    let mut elsewhere = SavedSession {
        settings: template.settings.clone(),
        ..session("c", None)
    };
    all.leave_to_folder(&mut elsewhere);
    assert_eq!(elsewhere.settings, template.settings);
}
