use std::fs;

use settings::{Credential, Credentials, CredentialsFile, SecretKind};

#[test]
fn keeps_what_is_saved_and_what_was_written_by_hand() {
    let folder = tempfile::tempdir().unwrap();
    let file = CredentialsFile::at(folder.path().join("new").join("credentials.toml"));
    assert_eq!(file.read().unwrap(), Credentials::default());
    let lab = Credential {
        id: "a".into(),
        name: "Lab".into(),
        user: Some("admin".into()),
        ..Credential::default()
    };
    let key = Credential {
        id: "b".into(),
        name: "My \"key\"".into(),
        user: None,
        kind: SecretKind::Passphrase,
        allowed: vec!["192.0.2.1:22".into()],
    };
    for credential in [&lab, &key] {
        file.change(|all| all.put(credential.clone())).unwrap();
    }
    assert_eq!(file.read().unwrap().all, [lab.clone(), key.clone()]);
    let text = fs::read_to_string(file.path()).unwrap();
    assert!(text.starts_with("# Names") && text.contains("kind = \"passphrase\""));

    fs::write(file.path(), text.replace("\"admin\"", "\"admin\" # shared")).unwrap();
    let renamed = Credential {
        name: "Lab 2".into(),
        ..lab
    };
    file.change(|all| {
        all.put(renamed.clone());
        all.remove("b");
    })
    .unwrap();
    assert_eq!(file.read().unwrap().all, [renamed]);
    assert!(
        fs::read_to_string(file.path())
            .unwrap()
            .contains("# shared")
    );
}

#[test]
fn a_mistake_is_reported_and_left_alone() {
    let folder = tempfile::tempdir().unwrap();
    let file = CredentialsFile::at(folder.path().join("credentials.toml"));
    for (text, expected) in [
        // Nobody should get the idea that this works.
        (
            "[[credential]]\nid = \"a\"\nname = \"Lab\"\npassword = \"x\"\n",
            "line 4",
        ),
        ("[[credential]]\nid = \"a\"\nname = \" \"\n", "no name"),
        (
            "[[credential]]\nid = \"a\"\nname = \"1\"\n[[credential]]\nid = \"a\"\nname = \"2\"\n",
            "twice",
        ),
    ] {
        fs::write(file.path(), text).unwrap();
        let error = file.read().unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert!(file.change(|all| all.all.clear()).is_err());
        assert_eq!(fs::read_to_string(file.path()).unwrap(), text);
    }
}
