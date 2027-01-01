use std::sync::mpsc;
use std::time::{Duration, Instant};

use futures::executor::block_on;
use keychain::{Fake, Keychain, Problem, Secret, Store};

/// Uses the real keychain of this computer, where there is one. Linux build machines have none.
#[test]
fn the_system_keeps_a_secret() {
    let id = format!("test-{}", std::process::id());
    let keychain = Keychain::system("Sabot test");
    let secret = || Secret::new("pässword 漢 \"1\"".into());
    match block_on(keychain.write(&id, secret())) {
        Err(Problem::Missing(why)) if cfg!(target_os = "linux") => {
            eprintln!("not tested: {why}");
            return;
        }
        written => written.unwrap(),
    }
    // As after a restart.
    let again = Keychain::system("Sabot test");
    assert_eq!(block_on(again.read(&id)), Ok(Some(secret())));
    block_on(again.write(&id, Secret::new("other".into()))).unwrap();
    let read = block_on(keychain.read(&id)).unwrap();
    assert_eq!(read.unwrap().as_str(), "other");

    block_on(keychain.delete(&id)).unwrap();
    assert_eq!(block_on(again.read(&id)), Ok(None));
    block_on(again.delete(&id)).unwrap();
}

#[test]
fn the_caller_never_waits() {
    /// Like a keychain that asks the user to unlock it.
    struct Locked(mpsc::Receiver<()>, Fake);

    impl Store for Locked {
        fn read(&mut self, id: &str) -> Result<Option<Secret>, Problem> {
            self.0.recv().unwrap();
            self.1.read(id)
        }
        fn write(&mut self, id: &str, secret: &Secret) -> Result<(), Problem> {
            self.1.write(id, secret)
        }
        fn delete(&mut self, id: &str) -> Result<(), Problem> {
            self.1.delete(id)
        }
    }

    let (unlock, locked) = mpsc::channel();
    let fake = Fake::default();
    let keychain = Keychain::new(Locked(locked, fake.clone()));
    let started = Instant::now();
    let _written = keychain.write("a", Secret::new("one".into()));
    let first = keychain.read("a");
    let _written = keychain.write("a", Secret::new("two".into()));
    let second = keychain.read("a");
    assert!(started.elapsed() < Duration::from_secs(5));

    // In the order they were asked, also when nobody waits for some of the answers.
    unlock.send(()).unwrap();
    assert_eq!(block_on(first).unwrap().unwrap().as_str(), "one");
    unlock.send(()).unwrap();
    assert_eq!(block_on(second).unwrap().unwrap().as_str(), "two");
}

#[test]
fn a_broken_store_is_reported() {
    struct Broken;

    impl Store for Broken {
        fn read(&mut self, _: &str) -> Result<Option<Secret>, Problem> {
            panic!("broken");
        }
        fn write(&mut self, _: &str, _: &Secret) -> Result<(), Problem> {
            Ok(())
        }
        fn delete(&mut self, _: &str) -> Result<(), Problem> {
            Ok(())
        }
    }

    let keychain = Keychain::new(Broken);
    for _ in 0..2 {
        assert!(matches!(
            block_on(keychain.read("a")),
            Err(Problem::Failed(_))
        ));
    }
}
