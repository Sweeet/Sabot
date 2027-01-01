//! All files here are made up.

use std::fs;

use settings::{
    Column, Credential, Credentials, Destination, Echo, Flow, Folder, Found, Import, KeyFrom,
    ParityBit, Protocol, SavedSession, SessionSettings, Sessions,
};

const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Export version="3.0">
  <key name="Firewalls"><key name="bastion"><string name="Hostname">192.0.2.250</string></key></key>
  <key name="Sessions">
    <key name="Default"><string name="Hostname"/><string name="Protocol Name">SSH2</string></key>
    <key name="Lab">
      <key name="__FolderData__"><dword name="Is Expanded">1</dword></key>
      <key name="Rack 2">
        <key name="lab-rtr-01">
          <dword name="Is Session">1</dword>
          <string name="Protocol Name">SSH2</string>
          <string name="Hostname">192.0.2.1</string>
          <dword name="[SSH2] Port">22</dword>
          <dword name="Port">23</dword>
          <string name="Username">admin</string>
          <string name="Password V2">02:5ec4e7</string>
          <string name="Firewall Name">Session:bastion</string>
          <dword name="Idle Check">1</dword>
          <string name="Idle String">\r</string>
          <dword name="Idle Timeout">61</dword>
          <array name="Description"><string>Spare &amp; old</string><string>router</string></array>
        </key>
        <key name="lab-rtr-02">
          <string name="Protocol Name">SSH2</string>
          <string name="Hostname">192.0.2.2</string>
          <dword name="[SSH2] Port">2222</dword>
          <string name="Identity Filename V2">C:\keys\lab.ppk::rawkey</string>
          <dword name="Use Global Public Key">0</dword>
          <string name="Firewall Name">Session:bastion</string>
        </key>
      </key>
      <key name="Empty"/>
      <key name="mux">
        <string name="Protocol Name">Telnet</string>
        <string name="Hostname">2001:db8::7</string>
        <dword name="Port">3083</dword>
        <dword name="Local Echo">1</dword>
      </key>
    </key>
    <key name="Console">
      <string name="Protocol Name">Serial</string>
      <string name="Com Port">COM3</string>
      <dword name="Baud Rate">115200</dword>
      <dword name="Data Bits">7</dword>
      <dword name="Parity">2</dword>
      <dword name="Stop Bits">2</dword>
      <dword name="XON Flow">1</dword>
    </key>
    <key name="Old one">
      <string name="Protocol Name">RLogin</string><string name="Hostname">192.0.2.9</string>
    </key>
    <key name="Nowhere"><string name="Protocol Name">SSH2</string></key>
  </key>
</Export>"#;

const REGISTRY: &str = r#"Windows Registry Editor Version 5.00

[HKEY_CURRENT_USER\Software\SimonTatham\PuTTY\Sessions\Default%20Settings]
"HostName"=""

[HKEY_CURRENT_USER\Software\SimonTatham\PuTTY\Sessions\lab%20rtr%2001]
"HostName"="ops@192.0.2.1"
"Protocol"="ssh"
"PortNumber"=dword:000008ae
"PublicKeyFile"="C:\\keys\\lab.ppk"
"ProxyMethod"=dword:00000000
"PortForwardings"="L8443=192.0.2.5:443"

[HKEY_CURRENT_USER\Software\SimonTatham\PuTTY\Sessions\mux]
"HostName"="192.0.2.7"
"Protocol"="telnet"
"PortNumber"=dword:00000017
"LocalEcho"=dword:00000001

[HKEY_CURRENT_USER\Software\SimonTatham\PuTTY\Sessions\console]
"Protocol"="serial"
"SerialLine"="COM4"
"SerialSpeed"=dword:00002580
"SerialParity"=dword:00000001
"SerialStopHalfbits"=dword:00000004
"SerialFlowControl"=dword:00000002

[HKEY_CURRENT_USER\Software\SimonTatham\PuTTY\Sessions\raw]
"HostName"="192.0.2.8"
"Protocol"="raw"

[HKEY_CURRENT_USER\Software\SimonTatham\PuTTY\SshHostKeys]
"rsa2@22:192.0.2.1"="0x1"
"#;

const BOOKMARKS: &str = "[Bookmarks]\r\nSubRep=\r\nImgNum=42\r\n\
top=#109#0%192.0.2.1%22%<default>%%-1%-1%%%%%0%0%0%_CurrentDrive_:\\keys\\a.ppk%%-1#Font%10#0# #-1\r\n\
[Bookmarks_1]\r\nSubRep=Lab\\Rack 2\r\nImgNum=41\r\n\
50__PERCENT__ r\u{e9}seau=#109#0%192.0.2.2%2222%admin%%-1%-1%%jump%22%me%0#Font%10#0#\r\n\
mux=#98#1%192.0.2.7%3083%%%2#Font%10#0#\r\n\
desktop=#91#4%192.0.2.8%3389%admin#Font#0#\r\n\
[Misc]\r\nnotes=#109#0%192.0.2.99%22%#\r\n";

fn sessions(bytes: &[u8]) -> Found {
    match Import::from_bytes(bytes).unwrap() {
        Import::Sessions(found) => found,
        Import::Table(table) => table.sessions(&table.guess()),
    }
}

/// One session, without its IDs.
fn one(found: &Found, path: &str, name: &str) -> SavedSession {
    let all = &found.sessions;
    let in_folder = |session: &&SavedSession| {
        let folder = session.folder.as_deref().map(|id| all.path(id).join("/"));
        session.name == name && folder.unwrap_or_default() == path
    };
    let session = all.sessions.iter().find(in_folder);
    SavedSession {
        id: String::new(),
        folder: None,
        ..session
            .unwrap_or_else(|| panic!("no {name} in {all:?}"))
            .clone()
    }
}

fn expected(
    name: &str,
    address: &str,
    notes: &str,
    change: impl FnOnce(&mut SessionSettings),
) -> SavedSession {
    let mut session = SavedSession {
        name: name.into(),
        address: address.into(),
        notes: notes.into(),
        ..SavedSession::default()
    };
    change(&mut session.settings);
    session
}

fn left_out(found: &Found) -> Vec<&str> {
    found.left_out.iter().map(String::as_str).collect()
}

fn skipped(found: &Found) -> Vec<(&str, usize)> {
    (found.skipped.iter())
        .map(|(why, names)| (why.as_str(), names.len()))
        .collect()
}

#[test]
fn xml_comes_in_with_its_folders() {
    let found = sessions(XML.as_bytes());
    assert_eq!(found.sessions.sessions.len(), 4);
    assert_eq!(found.sessions.folders.len(), 3);
    assert_eq!(
        one(&found, "Lab/Rack 2", "lab-rtr-01"),
        expected("lab-rtr-01", "192.0.2.1", "Spare & old\nrouter", |s| {
            s.user = Some("admin".into());
            s.idle_text = Some("\r".into());
            s.idle_minutes = Some(2);
        })
    );
    assert_eq!(
        one(&found, "Lab/Rack 2", "lab-rtr-02"),
        expected("lab-rtr-02", "192.0.2.2", "", |s| {
            s.port = Some(2222);
            s.key = Some(KeyFrom::File);
            s.key_file = Some("C:\\keys\\lab.ppk".into());
        })
    );
    assert_eq!(
        one(&found, "Lab", "mux"),
        expected("mux", "2001:db8::7", "", |s| {
            s.protocol = Some(Protocol::Telnet);
            s.port = Some(3083);
            s.local_echo = Some(Echo::On);
        })
    );
    assert_eq!(
        one(&found, "", "Console"),
        expected("Console", "COM3", "", |s| {
            s.protocol = Some(Protocol::Serial);
            s.baud_rate = Some(115200);
            s.data_bits = Some(7);
            s.parity = Some(ParityBit::Even);
            s.stop_bits = Some(2);
            s.flow_control = Some(Flow::Software);
        })
    );
    assert_eq!(
        skipped(&found),
        [("RLogin isn't supported", 1), ("no address", 1)]
    );
    assert_eq!(left_out(&found), ["Jump hosts and proxies"]);
    assert_eq!(found.passwords, 1);
    assert!(!format!("{found:?}").contains("5ec4e7"));
}

#[test]
fn registry_exports_come_in_as_regedit_writes_them() {
    let utf16: Vec<u8> = ("\u{feff}".chars())
        .chain(REGISTRY.replace('\n', "\r\n").chars())
        .collect::<String>()
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    for bytes in [REGISTRY.as_bytes(), &utf16] {
        let found = sessions(bytes);
        assert_eq!(found.sessions.sessions.len(), 3);
        assert_eq!(
            one(&found, "", "lab rtr 01"),
            expected("lab rtr 01", "192.0.2.1", "", |s| {
                s.user = Some("ops".into());
                s.port = Some(2222);
                s.key = Some(KeyFrom::File);
                s.key_file = Some("C:\\keys\\lab.ppk".into());
            })
        );
        assert_eq!(
            one(&found, "", "mux"),
            expected("mux", "192.0.2.7", "", |s| {
                s.protocol = Some(Protocol::Telnet);
                s.local_echo = Some(Echo::Off);
            })
        );
        assert_eq!(
            one(&found, "", "console"),
            expected("console", "COM4", "", |s| {
                s.protocol = Some(Protocol::Serial);
                s.parity = Some(ParityBit::Odd);
                s.stop_bits = Some(2);
                s.flow_control = Some(Flow::Hardware);
            })
        );
        assert_eq!(skipped(&found), [("raw isn't supported", 1)]);
        assert_eq!(left_out(&found), ["Port forwards"]);
    }
}

#[test]
fn bookmarks_come_in_with_their_folders() {
    let bytes: Vec<u8> = BOOKMARKS.chars().map(|char| char as u8).collect();
    let found = sessions(&bytes);
    assert_eq!(found.sessions.sessions.len(), 3);
    assert_eq!(
        one(&found, "", "top"),
        expected("top", "192.0.2.1", "", |s| {
            s.key = Some(KeyFrom::File);
            s.key_file = Some("C:\\keys\\a.ppk".into());
        })
    );
    assert_eq!(
        one(&found, "Lab/Rack 2", "50% réseau"),
        expected("50% réseau", "192.0.2.2", "", |s| {
            s.port = Some(2222);
            s.user = Some("admin".into());
        })
    );
    assert_eq!(
        one(&found, "Lab/Rack 2", "mux"),
        expected("mux", "192.0.2.7", "", |s| {
            s.protocol = Some(Protocol::Telnet);
            s.port = Some(3083);
        })
    );
    assert_eq!(skipped(&found), [("Remote Desktop isn't supported", 1)]);
    assert_eq!(left_out(&found), ["Jump hosts and proxies"]);
}

#[test]
fn tables_are_matched_by_the_names_of_their_columns() {
    let text = "Hostname;IP Address;Group;Login;Protocol;Port;Password;Comment;Vendor\r\n\
        lab-rtr-01;192.0.2.1;Lab/Rack 2;admin;SSH;;s3cret;\"Spare; \"\"old\"\"\nrouter\";Acme\r\n\
        ;;;;;;;;\r\n\
        mux;192.0.2.7;Lab;;telnet;3083\r\n\
        mail;192.0.2.8;;;smtp;25;;;Acme\r\n\
        typo;192.0.2.9;;;ssh;99999;;;\r\n\
        two words;not one;;;;;;;\r\n\
        ;ops@192.0.2.10:2200;;;;;;;\r\n";
    let found = sessions(text.as_bytes());
    assert_eq!(found.sessions.sessions.len(), 3);
    assert_eq!(
        one(&found, "Lab/Rack 2", "lab-rtr-01"),
        expected("lab-rtr-01", "192.0.2.1", "Spare; \"old\"\nrouter", |s| s
            .user =
            Some("admin".into()))
    );
    assert_eq!(
        one(&found, "Lab", "mux"),
        expected("mux", "192.0.2.7", "", |s| {
            s.protocol = Some(Protocol::Telnet);
            s.port = Some(3083);
        })
    );
    let unnamed = &found.sessions.sessions[2];
    assert_eq!(
        (unnamed.address.as_str(), unnamed.settings.port),
        ("192.0.2.10", Some(2200))
    );
    assert_eq!(found.skipped.values().flatten().count(), 3);
    assert_eq!(left_out(&found), ["Vendor"]);
    assert_eq!(found.passwords, 1);
    assert!(!format!("{found:?}").contains("s3cret"));
}

#[test]
fn a_table_works_without_known_names() {
    // A plain list has no header at all.
    let found = sessions(b"192.0.2.1\n192.0.2.2:2222\n\nrouter.example\n");
    let addresses: Vec<_> = (found.sessions.sessions.iter())
        .map(|session| (&*session.name, &*session.address, session.settings.port))
        .collect();
    assert_eq!(
        addresses,
        [
            ("192.0.2.1", "192.0.2.1", None),
            ("192.0.2.2:2222", "192.0.2.2", Some(2222)),
            ("router.example", "router.example", None)
        ]
    );

    let Import::Table(table) = Import::from_bytes(b"Naam,Plek\nrtr,lab.example\n").unwrap() else {
        panic!("not a table");
    };
    let mut columns = table.guess();
    assert_eq!(columns.get(Column::Address), None);
    assert_eq!(table.sessions(&columns), Found::default());
    columns.set(Column::Name, Some(1));
    columns.set(Column::Address, Some(1));
    assert_eq!(columns.get(Column::Name), None);
    columns.set(Column::Name, Some(0));
    let found = table.sessions(&columns);
    assert_eq!(
        one(&found, "", "rtr"),
        expected("rtr", "lab.example", "", |_| {})
    );
}

#[test]
fn damaged_files_say_what_is_wrong() {
    for (text, expected) in [
        ("", "empty"),
        ("name,address\n", "no sessions"),
        ("name,address\na,\"192.0.2.1\n", "line 2"),
        ("PK\u{3}\u{4}\0\0", "isn't text"),
        (&XML[..900], "damaged"),
        ("<html></html>", "no list of sessions"),
        ("REGEDIT4\n", "No sessions"),
        ("[Bookmarks]\nSubRep=\n", "No sessions"),
        ("[[session]]\nid = \"a\"\n", "line 1"),
        (
            "[[session]]\nid = \"a\"\nname = \"A\"\naddress = \"a\"\nfolder = \"b\"\n",
            "isn't there",
        ),
    ] {
        let error = Import::from_bytes(text.as_bytes()).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
        assert!(error.ends_with('.'), "{error}");
    }
    // Cut anywhere, nothing panics.
    for text in [XML, REGISTRY, BOOKMARKS, "a;\"b\"\n1;2"] {
        for end in 0..text.len() {
            let _ = Import::from_bytes(&text.as_bytes()[..end]);
        }
    }
}

#[test]
fn what_is_there_already_is_not_added_again() {
    let mut saved = Sessions::default();
    let found = sessions(XML.as_bytes());
    let to = Destination::Named {
        id: "new".into(),
        name: "Imported".into(),
    };
    let added = saved.import(&found.sessions, &to);
    assert_eq!((added.sessions, added.folders, added.duplicates), (4, 4, 0));
    let places: Vec<_> = (saved.folders.iter())
        .map(|folder| saved.path(&folder.id).join("/"))
        .collect();
    assert!(places.contains(&"Imported/Lab/Rack 2".into()), "{places:?}");

    // The same file later, with one more session, by name and by choosing the folder.
    saved.remove(&saved.sessions[0].id.clone());
    let before = saved.clone();
    for to in [
        Destination::Named {
            id: "other".into(),
            name: "Imported".into(),
        },
        Destination::Folder(Some("new".into())),
    ] {
        let mut saved = before.clone();
        let added = saved.import(&sessions(XML.as_bytes()).sessions, &to);
        assert_eq!((added.sessions, added.folders, added.duplicates), (1, 0, 3));
    }
    // A folder that is gone doesn't lose anything.
    let gone = Destination::Folder(Some("gone".into()));
    let again = sessions(XML.as_bytes()).sessions;
    assert_eq!(saved.import(&again, &gone).sessions, 4);
    assert!(saved.path(&saved.folders.last().unwrap().id).len() <= 2);
}

#[test]
fn an_export_comes_back_the_same() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("lab.toml");
    let all = sessions(XML.as_bytes()).sessions;
    let lab = all.folders.iter().find(|f| f.name == "Lab").unwrap();

    for (part, count) in [(None, 4), (Some(lab.id.as_str()), 3)] {
        all.part(part)
            .export(&path, &Credentials::default())
            .unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# Exported sessions"), "{text}");
        let Import::Sessions(found) = Import::read(&path).unwrap() else {
            panic!("not ours");
        };
        assert_eq!(found.sessions.sessions.len(), count);
        for session in &found.sessions.sessions {
            // New IDs, and everything else as it was.
            assert!(all.session(&session.id).is_none());
            let path = session.folder.as_deref().map(|id| found.sessions.path(id));
            let same = all.sessions.iter().any(|old| {
                old.folder.as_deref().map(|id| all.path(id)) == path
                    && old.settings == session.settings
                    && (&old.name, &old.address, &old.notes)
                        == (&session.name, &session.address, &session.notes)
            });
            assert!(same, "{session:?}");
        }
    }
}

#[test]
fn folders_in_any_order_and_settings_from_later_versions_are_read() {
    let text = "[[folder]]\nid = \"in\"\nname = \"Inner\"\nparent = \"out\"\n\
        [[folder]]\nid = \"out\"\nname = \"Outer\"\n\
        [[session]]\nid = \"a\"\nname = \"A\"\naddress = \"192.0.2.1\"\nfolder = \"in\"\nsparkle = 3\n";
    let found = sessions(text.as_bytes());
    assert_eq!(left_out(&found), ["sparkle"]);
    let mut saved = Sessions::default();
    saved.put_folder(Folder {
        id: "in".into(),
        name: "Mine".into(),
        parent: None,
        ..Default::default()
    });
    let added = saved.import(&found.sessions, &Destination::Folder(None));
    assert_eq!((added.sessions, added.folders), (1, 2));
    let folder = saved.sessions[0].folder.clone().unwrap();
    assert_eq!(saved.path(&folder), ["Outer", "Inner"]);
}

#[test]
fn an_exported_folder_keeps_what_it_gets_from_above() {
    let text = "[[folder]]\nid = \"out\"\nname = \"Outer\"\nuser = \"admin\"\nport = 2222\n\
        [[folder]]\nid = \"in\"\nname = \"Inner\"\nparent = \"out\"\nport = 22\n\
        [[session]]\nid = \"a\"\nname = \"A\"\naddress = \"192.0.2.1\"\nfolder = \"in\"\n";
    let all = sessions(text.as_bytes()).sessions;
    let inner = all.folders.iter().find(|folder| folder.name == "Inner");
    let part = all.part(Some(&inner.unwrap().id));
    assert_eq!(part.folders.len(), 1);
    let settings = part.settings_of(&part.sessions[0]);
    assert_eq!(settings, all.settings_of(&all.sessions[0]));
    assert_eq!(settings.user.as_deref(), Some("admin"));
    assert_eq!(settings.port, Some(22));
}

#[test]
fn jump_hosts_still_lead_to_the_same_session_after_an_import() {
    let text = "[[folder]]\nid = \"f\"\nname = \"Lab\"\njump_host = \"a\"\n\
        [[session]]\nid = \"a\"\nname = \"Jump\"\naddress = \"192.0.2.1\"\n\
        [[session]]\nid = \"b\"\nname = \"B\"\naddress = \"192.0.2.2\"\nfolder = \"f\"\n\
        [[session]]\nid = \"c\"\nname = \"C\"\naddress = \"192.0.2.3\"\njump_host = \"a\"\n\
        [[session]]\nid = \"d\"\nname = \"D\"\naddress = \"192.0.2.3\"\njump_host = \"here\"\n";
    let found = sessions(text.as_bytes());
    let goes_through = |all: &Sessions, name: &str| {
        let session = all.sessions.iter().find(|session| session.name == name);
        all.jump_host_of(session.unwrap()).map(str::to_owned)
    };
    let id = |all: &Sessions| {
        let jump = all.sessions.iter().find(|session| session.name == "Jump");
        jump.map(|session| session.id.clone())
    };
    // Also if the jump host is here already, with another ID.
    let mut here = Sessions::default();
    here.put_session(SavedSession {
        id: "mine".into(),
        name: "Jump".into(),
        address: "192.0.2.1".into(),
        ..SavedSession::default()
    });
    for mut all in [Sessions::default(), here] {
        all.import(&found.sessions, &Destination::Folder(None));
        assert!(id(&all).is_some_and(|id| id != "a"));
        assert_eq!(goes_through(&all, "B"), id(&all));
        assert_eq!(goes_through(&all, "C"), id(&all));
        assert_eq!(goes_through(&all, "D").as_deref(), Some("here"));
    }
}

#[test]
fn credentials_go_by_name_and_only_when_allowed() {
    let credentials = |all: &[(&str, &str)]| {
        let all = all.iter().map(|(id, name)| Credential {
            id: (*id).into(),
            name: (*name).into(),
            user: Some("hidden".into()),
            ..Credential::default()
        });
        Credentials { all: all.collect() }
    };
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("lab.toml");
    let mut all = Sessions::default();
    for (name, credential) in [("a", "id1"), ("b", "id2"), ("c", "gone")] {
        let mut session = expected(name, "192.0.2.1", "", |s| {
            s.credential = Some(credential.into());
        });
        session.id = name.into();
        all.put_session(session);
    }
    let here = credentials(&[("id1", "Lab"), ("id2", "Core")]);
    all.export(&path, &here).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"Lab\""), "{text}");
    for hidden in ["id1", "gone", "hidden"] {
        assert!(!text.contains(hidden), "{text}");
    }

    // Another computer has one of them, and two with the other name.
    let there = credentials(&[("x", "Lab"), ("y", "Core"), ("z", "Core")]);
    for (allowed, linked) in [(false, None), (true, Some("x"))] {
        let mut found = sessions(text.as_bytes());
        let asked = found.link_credentials(&there, allowed);
        assert_eq!(asked.saved.into_iter().collect::<Vec<_>>(), ["Lab"]);
        assert_eq!(asked.missing.into_iter().collect::<Vec<_>>(), ["Core"]);
        let used: Vec<_> = (found.sessions.sessions.iter())
            .map(|session| session.settings.credential.as_deref())
            .collect();
        assert_eq!(used, [linked, None, None]);
    }
}

#[test]
fn an_exported_folder_takes_its_jump_hosts_along() {
    let text = "[[folder]]\nid = \"f\"\nname = \"Lab\"\njump_host = \"b\"\n\
        [[folder]]\nid = \"g\"\nname = \"Jumps\"\nuser = \"admin\"\n\
        [[session]]\nid = \"a\"\nname = \"A\"\naddress = \"192.0.2.1\"\nfolder = \"g\"\n\
        [[session]]\nid = \"b\"\nname = \"B\"\naddress = \"192.0.2.2\"\nfolder = \"g\"\njump_host = \"a\"\n\
        [[session]]\nid = \"c\"\nname = \"C\"\naddress = \"192.0.2.3\"\nfolder = \"f\"\n\
        [[session]]\nid = \"d\"\nname = \"D\"\naddress = \"192.0.2.4\"\nfolder = \"g\"\n";
    let all = sessions(text.as_bytes()).sessions;
    let lab = all.folders.iter().find(|folder| folder.name == "Lab");
    let part = all.part(Some(&lab.unwrap().id));
    let names: Vec<_> = part.sessions.iter().map(|session| &*session.name).collect();
    assert_eq!(names, ["C", "B", "A"]);
    let [c, b, a] = &part.sessions[..] else {
        panic!("{part:?}");
    };
    assert_eq!(part.jump_host_of(c), Some(&*b.id));
    assert_eq!(part.jump_host_of(b), Some(&*a.id));
    assert_eq!(part.jump_host_of(a), None);
    assert_eq!(part.settings_of(a).user.as_deref(), Some("admin"));
}

#[test]
fn credentials_of_folders_need_the_same_permission() {
    let credential = |id: &str, name: &str| Credential {
        id: id.into(),
        name: name.into(),
        ..Credential::default()
    };
    let here = Credentials {
        all: vec![credential("id1", "Lab"), credential("id2", "Core")],
    };
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("lab.toml");
    let text = "[[folder]]\nid = \"out\"\nname = \"Outer\"\ncredential = \"id1\"\n\
        [[folder]]\nid = \"in\"\nname = \"Inner\"\nparent = \"out\"\ncredential = \"id2\"\n\
        [[session]]\nid = \"a\"\nname = \"a\"\naddress = \"192.0.2.1\"\nfolder = \"in\"\n\
        [[session]]\nid = \"b\"\nname = \"b\"\naddress = \"192.0.2.2\"\nfolder = \"out\"\n\
        [[session]]\nid = \"c\"\nname = \"c\"\naddress = \"192.0.2.3\"\nfolder = \"out\"\n\
        credential = \"\"\n";
    let all = sessions(text.as_bytes()).sessions;
    all.export(&path, &here).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"Lab\"") && text.contains("\"Core\""));
    assert!(!text.contains("id1") && !text.contains("id2"), "{text}");

    // "Core" isn't there, so what is in "Inner" has none, and not the one of "Outer".
    let there = Credentials {
        all: vec![credential("x", "Lab")],
    };
    for (allowed, expected) in [(false, [None; 3]), (true, [None, Some("x"), None])] {
        let mut found = sessions(text.as_bytes());
        let asked = found.link_credentials(&there, allowed);
        assert_eq!(asked.saved.into_iter().collect::<Vec<_>>(), ["Lab"]);
        assert_eq!(asked.missing.into_iter().collect::<Vec<_>>(), ["Core"]);
        let all = &found.sessions;
        let used = (all.sessions.iter()).map(|session| all.settings_of(session).credential);
        let used: Vec<_> = used.map(|id| id.filter(|id| !id.is_empty())).collect();
        assert_eq!(
            used.iter().map(Option::as_deref).collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn an_import_tells_which_credentials_it_gets_from_folders_here() {
    let mut here = Sessions::default();
    here.put_folder(Folder {
        id: "lab".into(),
        name: "Lab".into(),
        settings: SessionSettings {
            credential: Some("x".into()),
            ..SessionSettings::default()
        },
        ..Folder::default()
    });
    let text = "[[folder]]\nid = \"l\"\nname = \"Lab\"\n\
        [[session]]\nid = \"a\"\nname = \"a\"\naddress = \"192.0.2.1\"\nfolder = \"l\"\n";
    let found = sessions(text.as_bytes()).sessions;
    let before = here.folders.clone();
    let elsewhere = Destination::Named {
        id: "new".into(),
        name: "New".into(),
    };
    let inside = Destination::Folder(Some("lab".into()));
    for (to, expected) in [
        // The file's folder becomes one with ours.
        (Destination::Folder(None), vec!["x"]),
        (inside, vec!["x"]),
        (elsewhere, vec![]),
    ] {
        let mut all = here.clone();
        let added = all.import(&found, &to);
        let used = all.credentials_from(&before, added.sessions);
        assert_eq!(used.into_iter().collect::<Vec<_>>(), expected, "{to:?}");
    }
}

#[test]
fn credentials_of_logon_steps_need_the_same_permission() {
    let credential = |id: &str, name: &str| Credential {
        id: id.into(),
        name: name.into(),
        ..Credential::default()
    };
    let here = Credentials {
        all: vec![credential("id1", "Lab"), credential("id2", "Core")],
    };
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("lab.toml");
    let text = "[[folder]]\nid = \"f\"\nname = \"Lab\"\n\
        logon_steps = [{ send = \"{password}\", credential = \"id1\" }, { send = \"{password}\" }]\n\
        [[session]]\nid = \"a\"\nname = \"a\"\naddress = \"192.0.2.1\"\nfolder = \"f\"\n\
        [[session]]\nid = \"b\"\nname = \"b\"\naddress = \"192.0.2.2\"\n\
        logon_steps = [{ send = \"{password}\", credential = \"id2\" }]\n";
    let all = sessions(text.as_bytes()).sessions;
    all.export(&path, &here).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"Lab\"") && text.contains("\"Core\""));
    assert!(!text.contains("id1") && !text.contains("id2"), "{text}");

    let there = Credentials {
        all: vec![credential("x", "Lab")],
    };
    let used = |all: &Sessions, name: &str| -> Vec<_> {
        let session = all.sessions.iter().find(|session| session.name == name);
        let steps = all.settings_of(session.unwrap()).logon_steps;
        steps
            .unwrap()
            .into_iter()
            .map(|step| step.credential)
            .collect()
    };
    // One that is dropped must not become the session's, so it is asked for.
    let ask = Some(String::new());
    for (allowed, lab) in [(false, ask.clone()), (true, Some("x".into()))] {
        let mut found = sessions(text.as_bytes());
        let asked = found.link_credentials(&there, allowed);
        assert_eq!(asked.saved.into_iter().collect::<Vec<_>>(), ["Lab"]);
        assert_eq!(asked.missing.into_iter().collect::<Vec<_>>(), ["Core"]);
        assert_eq!(used(&found.sessions, "a"), [lab, None]);
        assert_eq!(used(&found.sessions, "b"), std::slice::from_ref(&ask));
    }

    // What comes into a folder gets its steps, and so their credentials.
    let text = "[[session]]\nid = \"c\"\nname = \"c\"\naddress = \"192.0.2.3\"\n";
    let found = sessions(text.as_bytes()).sessions;
    let mut into = all.clone();
    let lab = into.folders[0].id.clone();
    let added = into.import(&found, &Destination::Folder(Some(lab)));
    let used = into.credentials_from(&all.folders, added.sessions);
    assert_eq!(used.into_iter().collect::<Vec<_>>(), ["id1"]);
}
