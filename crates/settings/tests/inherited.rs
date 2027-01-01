use settings::{
    Backspace, Color, Colors, Echo, EnterKey, Flow, Folder, KeyFrom, Mark, ParityBit, Protocol,
    SavedSession, SavedStep, SessionSettings, Sessions, SessionsFile, Setting, Settings,
};

/// Every setting, each different from `everything` with another number.
fn everything(number: u8) -> SessionSettings {
    let odd = number % 2 == 1;
    let text = |what: &str| Some(format!("{what}{number}"));
    let color = Some(Color {
        r: number,
        g: 0,
        b: 0,
    });
    let mut colors = Colors {
        background: color,
        text: color,
        cursor: color,
        ..Colors::default()
    };
    colors.named_mut().into_iter().for_each(|c| *c = color);
    SessionSettings {
        protocol: Some(if odd { Protocol::Ssh } else { Protocol::Telnet }),
        port: Some(1000 + u16::from(number)),
        user: text("user"),
        key: Some(if odd { KeyFrom::File } else { KeyFrom::None }),
        key_file: text("file"),
        files_only: Some(odd),
        old_algorithms: Some(odd),
        local_echo: Some(if odd { Echo::On } else { Echo::Off }),
        enter: Some(if odd { EnterKey::Cr } else { EnterKey::Crlf }),
        baud_rate: Some(9600 + u32::from(number)),
        data_bits: Some(5 + number % 4),
        parity: Some(if odd { ParityBit::Odd } else { ParityBit::Even }),
        stop_bits: Some(1 + number % 2),
        flow_control: Some(if odd { Flow::Hardware } else { Flow::Software }),
        idle_text: text("idle"),
        idle_minutes: Some(number.into()),
        terminal_name: text("vt"),
        backspace: Some(if odd {
            Backspace::CtrlH
        } else {
            Backspace::Delete
        }),
        paste_character_delay_ms: Some(number.into()),
        paste_line_delay_ms: Some(number.into()),
        log_every_connection: Some(odd),
        font: text("font"),
        font_size: Some(10. + f32::from(number)),
        credential: text("credential"),
        jump_host: text("jump"),
        logon_steps: Some(vec![SavedStep {
            send: format!("{number}"),
            ..SavedStep::default()
        }]),
        forwards: Some(vec![format!("{number} to 192.0.2.1:80").parse().unwrap()]),
        auto_reconnect: Some(odd),
        mark: Some(if odd { Mark::Red } else { Mark::None }),
        button_set: text("buttons"),
        colors,
    }
}

fn only(setting: Setting, from: &SessionSettings) -> SessionSettings {
    let mut only = SessionSettings::default();
    only.take(setting, from);
    only
}

fn folder(id: &str, parent: Option<&str>, settings: SessionSettings) -> Folder {
    Folder {
        id: id.into(),
        name: id.into(),
        parent: parent.map(Into::into),
        settings,
        ..Folder::default()
    }
}

fn session(folder: &str, settings: SessionSettings) -> SavedSession {
    SavedSession {
        id: "session".into(),
        name: "session".into(),
        folder: Some(folder.into()),
        address: "192.0.2.1".into(),
        settings,
        ..SavedSession::default()
    }
}

#[test]
fn every_setting_can_be_taken_alone() {
    let (all, none) = (everything(1), SessionSettings::default());
    assert_eq!(none.clone().with(&all), all);
    assert_eq!(all.chosen().count(), Setting::all().count());
    assert_eq!(none.chosen().count(), 0);
    for setting in Setting::all() {
        let one = only(setting, &all);
        assert_eq!(one.chosen().collect::<Vec<_>>(), [setting]);
        assert!(!all.same(setting, &everything(2)), "{setting:?}");
    }
}

#[test]
fn the_nearest_one_wins_for_every_setting() {
    for setting in Setting::all() {
        // A port only reaches sessions with the same protocol, which this test isn't about.
        let level = |number| only(setting, &everything(number));
        let none = SessionSettings::default;
        for (top, middle, bottom, own, expected, from) in [
            (level(1), level(2), level(3), level(4), level(4), "bottom"),
            (level(1), level(2), level(3), none(), level(3), "bottom"),
            (level(1), level(2), none(), none(), level(2), "middle"),
            (level(1), none(), none(), none(), level(1), "top"),
            (none(), none(), none(), none(), none(), ""),
        ] {
            let all = Sessions {
                folders: vec![
                    folder("bottom", Some("middle"), bottom),
                    folder("top", None, top),
                    folder("middle", Some("top"), middle),
                    folder("other", None, everything(9)),
                ],
                sessions: vec![session("bottom", own)],
                ..Sessions::default()
            };
            let found = all.settings_of(&all.sessions[0]);
            assert_eq!(found, expected, "{setting:?}");
            let inherited = all.inherited(Some("bottom"), None);
            let origin = inherited.from.get(&setting).map_or("", |id| id);
            assert_eq!(origin, from, "{setting:?}");
        }
    }
}

#[test]
fn a_port_is_only_for_the_folders_protocol() {
    let port = |port, protocol| SessionSettings {
        port: Some(port),
        protocol,
        ..SessionSettings::default()
    };
    let with = |protocol| SessionSettings {
        protocol: Some(protocol),
        ..SessionSettings::default()
    };
    let all = Sessions {
        folders: vec![
            folder("ssh", None, port(2222, None)),
            folder("telnet", Some("ssh"), port(3083, Some(Protocol::Telnet))),
            folder("inner", Some("telnet"), SessionSettings::default()),
        ],
        sessions: vec![],
        ..Sessions::default()
    };
    for (place, settings, expected) in [
        ("ssh", SessionSettings::default(), Some(2222)),
        ("ssh", with(Protocol::Telnet), None),
        ("inner", SessionSettings::default(), Some(3083)),
        ("inner", with(Protocol::Ssh), Some(2222)),
        ("inner", port(1, Some(Protocol::Serial)), Some(1)),
    ] {
        let found = all.settings_of(&session(place, settings.clone()));
        assert_eq!(found.port, expected, "{place} {settings:?}");
    }
}

#[test]
fn settings_toml_is_below_the_folders() {
    let mut app = Settings::default();
    app.terminal.colors.red = everything(7).colors.red;
    app.paste.line_delay_ms = 5;
    assert_eq!(app.with(&SessionSettings::default()), app);
    assert_eq!(app.for_sessions(true).paste_line_delay_ms, Some(50));

    // Everything that settings.toml has too, and only that, is put in its place.
    let all = everything(1);
    let changed = app.with(&all);
    for serial in [false, true] {
        let result = changed.for_sessions(serial);
        assert_eq!(result.chosen().count(), 7 + 19);
        for setting in result.chosen() {
            assert!(result.same(setting, &all), "{setting:?}");
        }
    }
    // One color leaves the others.
    let one = app.with(&only(Setting::Text, &all)).terminal.colors;
    assert_eq!(
        (one.text, one.red),
        (all.colors.text, everything(7).colors.red)
    );
}

#[test]
fn everything_comes_back_from_the_file() {
    let home = tempfile::tempdir().unwrap();
    let file = SessionsFile::at(home.path().join("sessions.toml"));
    let mut settings = everything(1);
    settings.font_size = Some(12.3);
    let all = Sessions {
        folders: vec![folder("lab", None, settings.clone())],
        sessions: vec![session("lab", settings.clone())],
        ..Sessions::default()
    };
    let added = all.clone();
    file.change(move |sessions| *sessions = added).unwrap();
    assert_eq!(file.read().unwrap(), all);
    let text = std::fs::read_to_string(file.path()).unwrap();
    assert!(text.contains("font_size = 12.3\n"), "{text}");
    assert!(
        text.contains("colors = { background = \"#010000\""),
        "{text}"
    );

    // One color is added to an entry without any, and taken away again.
    let change = |color: Option<Color>| {
        file.change(|sessions| {
            let mut lab = sessions.folders[0].clone();
            lab.settings = SessionSettings::default();
            lab.settings.colors.text = color;
            sessions.put_folder(lab);
        })
        .unwrap();
        let text = std::fs::read_to_string(file.path()).unwrap();
        assert_eq!(file.read().unwrap().folders[0].settings.colors.text, color);
        text.split("[[session]]").next().unwrap().to_owned()
    };
    let plain = change(None);
    let colored = change(settings.colors.text);
    assert_eq!(
        colored.trim(),
        format!("{}\ncolors = {{ text = \"#010000\" }}", plain.trim())
    );
    assert_eq!(change(None), plain);
}
