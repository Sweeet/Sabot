use settings::{
    Edge, LayoutsFile, Pane, Panels, SavedLayout, SavedTab, SavedWindow, SessionSettings, State,
    StateFile,
};

const ALL: [(&str, Edge); 4] = [
    ("Sessions", Edge::Left),
    ("Templates", Edge::Left),
    ("Files", Edge::Left),
    ("Commands", Edge::Below),
];

#[test]
fn panels_move_between_the_edges_and_keep_their_order() {
    let mut panels = Panels::default();
    assert_eq!(
        panels.at(Edge::Left, &ALL),
        ["Sessions", "Templates", "Files"]
    );
    assert_eq!(panels.at(Edge::Below, &ALL), ["Commands"]);

    panels.put("Files", Edge::Left, 0, &ALL);
    assert_eq!(
        panels.at(Edge::Left, &ALL),
        ["Files", "Sessions", "Templates"]
    );
    // Down, counted with itself still in the old place.
    panels.put("Files", Edge::Left, 2, &ALL);
    assert_eq!(
        panels.at(Edge::Left, &ALL),
        ["Sessions", "Files", "Templates"]
    );
    for place in [1, 2] {
        panels.put("Files", Edge::Left, place, &ALL);
        assert_eq!(
            panels.at(Edge::Left, &ALL),
            ["Sessions", "Files", "Templates"]
        );
    }

    panels.right.shown = false;
    panels.put("Files", Edge::Right, 9, &ALL);
    panels.put("Commands", Edge::Right, 0, &ALL);
    assert!(panels.right.shown);
    assert_eq!(panels.at(Edge::Right, &ALL), ["Commands", "Files"]);
    assert_eq!(panels.at(Edge::Left, &ALL), ["Sessions", "Templates"]);
    assert!(panels.at(Edge::Below, &ALL).is_empty());

    // One that is new in the app appears where it starts, after the others.
    let mut more = ALL.to_vec();
    more.insert(0, ("New", Edge::Left));
    assert_eq!(
        panels.at(Edge::Left, &more),
        ["Sessions", "Templates", "New"]
    );
    // One that this version doesn't know isn't shown, and isn't forgotten.
    panels.put("Templates", Edge::Below, 0, &ALL[..2]);
    assert_eq!(panels.at(Edge::Right, &ALL), ["Commands", "Files"]);
}

fn split() -> Pane {
    let device = SavedTab {
        address: Some("admin@192.0.2.1:2222".into()),
        name: "core".into(),
        renamed: true,
        settings: SessionSettings {
            port: Some(2222),
            old_algorithms: Some(true),
            ..SessionSettings::default()
        },
        ..SavedTab::default()
    };
    let saved = SavedTab {
        session: Some("a".into()),
        waits: true,
        in_use: true,
        ..SavedTab::default()
    };
    let shell = SavedTab {
        shell: Some("PowerShell".into()),
        ..SavedTab::default()
    };
    Pane::Split {
        stacked: false,
        sizes: vec![400., 600.],
        parts: vec![
            Pane::Tabs {
                shown: 1,
                tabs: vec![device, saved],
            },
            Pane::Split {
                stacked: true,
                sizes: vec![100., 200.],
                parts: vec![
                    Pane::Tabs {
                        shown: 0,
                        tabs: vec![shell],
                    },
                    Pane::Tabs {
                        shown: 0,
                        tabs: vec![SavedTab::default()],
                    },
                ],
            },
        ],
    }
}

#[test]
fn windows_are_read_as_they_were_written() {
    let folder = tempfile::tempdir().unwrap();
    let file = StateFile::at(folder.path().join("state.toml"));
    let mut state = State {
        locked: true,
        windows: vec![
            SavedWindow {
                bounds: Some([10., -20., 1100., 700.]),
                maximized: true,
                tabs: split(),
                ..SavedWindow::default()
            },
            SavedWindow::default(),
        ],
        ..State::default()
    };
    state.panels.shares.insert("Files".into(), 120.);
    file.write(&state).unwrap();
    assert_eq!(file.read(), state);

    // Only one copy of the app says how it was left.
    let claim = file.claim();
    assert!(claim.is_some() && file.claim().is_none());
    drop(claim);
    assert!(file.claim().is_some());
}

#[test]
fn layouts_are_kept_by_name() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("layouts.toml");
    let file = LayoutsFile::at(path.clone());
    assert_eq!(file.read(), Ok(vec![]));
    let layout = |name: &str, tabs| SavedLayout {
        name: name.into(),
        tabs,
        ..SavedLayout::default()
    };
    file.save(layout("night", Pane::default())).unwrap();
    file.save(layout("Lab", Pane::default())).unwrap();
    let all = file.save(layout("night", split())).unwrap();
    assert_eq!(
        all,
        [layout("Lab", Pane::default()), layout("night", split())]
    );
    assert_eq!(file.read(), Ok(all));
    assert_eq!(file.delete("Lab").unwrap(), [layout("night", split())]);

    // Somebody's work isn't thrown away because of a mistake.
    std::fs::write(&path, "[[layouts]]\nname = 5\n").unwrap();
    let error = file.save(layout("Lab", Pane::default())).unwrap_err();
    assert!(error.contains("line 2"), "{error}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "[[layouts]]\nname = 5\n"
    );
}
