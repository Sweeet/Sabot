//! Passwords in the system's own keychain: Credential Manager on Windows, Keychain on macOS and the
//! Secret Service on Linux. There is no other place that secrets are kept, and never a file.

mod system;

use std::collections::HashMap;
use std::fmt;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;
use zeroize::Zeroizing;

/// Wiped from memory when dropped. Take care not to print it.
pub type Secret = Zeroizing<String>;

/// Why the keychain didn't do what was asked. The text is a sentence for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// This computer has no keychain, or it isn't running.
    Missing(String),
    /// It is locked, or the user didn't allow it.
    Refused(String),
    Failed(String),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Self::Missing(text) | Self::Refused(text) | Self::Failed(text)) = self;
        f.write_str(text)
    }
}

/// What holds the secrets. Everything in it can wait for the user, so it is only used on the
/// keychain's own thread.
pub trait Store: Send {
    /// `None` if there is no such secret.
    fn read(&mut self, id: &str) -> Result<Option<Secret>, Problem>;
    fn write(&mut self, id: &str, secret: &Secret) -> Result<(), Problem>;
    /// Also works if there is no such secret.
    fn delete(&mut self, id: &str) -> Result<(), Problem>;
}

type Job = Box<dyn FnOnce(&mut dyn Store) + Send>;

/// Asks the keychain without blocking the caller. It works one request at a time, in order, and
/// only the thread of its own waits when the system asks the user to unlock it.
///
/// A request is made when the function is called. The future that it returns only waits for the
/// answer, and runs on any executor.
#[derive(Clone)]
pub struct Keychain {
    jobs: mpsc::Sender<Job>,
}

impl Keychain {
    /// The system's own. `service` is what its secrets are listed under.
    pub fn system(service: &str) -> Self {
        Self::new(system::System::new(service))
    }

    /// The thread ends with the last clone.
    pub fn new(mut store: impl Store + 'static) -> Self {
        let (jobs, waiting) = mpsc::channel::<Job>();
        // If it can't start, every request fails.
        let _ = std::thread::Builder::new()
            .name("keychain".into())
            .spawn(move || {
                for job in waiting {
                    job(&mut store);
                }
            });
        Self { jobs }
    }

    pub fn read(&self, id: &str) -> impl Future<Output = Result<Option<Secret>, Problem>> + use<> {
        let id = id.to_owned();
        self.ask(move |store| store.read(&id))
    }

    pub fn write(
        &self,
        id: &str,
        secret: Secret,
    ) -> impl Future<Output = Result<(), Problem>> + use<> {
        let id = id.to_owned();
        self.ask(move |store| store.write(&id, &secret))
    }

    pub fn delete(&self, id: &str) -> impl Future<Output = Result<(), Problem>> + use<> {
        let id = id.to_owned();
        self.ask(move |store| store.delete(&id))
    }

    fn ask<T, F>(&self, job: F) -> impl Future<Output = Result<T, Problem>> + use<T, F>
    where
        T: Send + 'static,
        F: FnOnce(&mut dyn Store) -> Result<T, Problem> + Send + 'static,
    {
        let (sender, answer) = oneshot::channel();
        // If the thread is gone, the sender is dropped with the job.
        let _ = self.jobs.send(Box::new(move |store| {
            let _ = sender.send(job(store));
        }));
        async move {
            let stopped = || Problem::Failed("The keychain stopped unexpectedly.".into());
            answer.await.unwrap_or_else(|_| Err(stopped()))
        }
    }
}

/// Keeps secrets in memory, for tests. Clones share them.
#[derive(Clone, Default)]
pub struct Fake(Arc<Mutex<FakeState>>);

#[derive(Default)]
struct FakeState {
    secrets: HashMap<String, Secret>,
    problem: Option<Problem>,
    reads: usize,
}

impl Fake {
    /// Every request fails with this until it is taken back.
    pub fn set_problem(&self, problem: Option<Problem>) {
        self.state().problem = problem;
    }

    pub fn secret(&self, id: &str) -> Option<String> {
        self.state()
            .secrets
            .get(id)
            .map(|secret| secret.to_string())
    }

    pub fn len(&self) -> usize {
        self.state().secrets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// How often a secret was asked for.
    pub fn reads(&self) -> usize {
        self.state().reads
    }

    fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn working(&self) -> Result<std::sync::MutexGuard<'_, FakeState>, Problem> {
        let state = self.state();
        state.problem.clone().map_or(Ok(state), Err)
    }
}

impl Store for Fake {
    fn read(&mut self, id: &str) -> Result<Option<Secret>, Problem> {
        self.state().reads += 1;
        Ok(self.working()?.secrets.get(id).cloned())
    }

    fn write(&mut self, id: &str, secret: &Secret) -> Result<(), Problem> {
        self.working()?.secrets.insert(id.into(), secret.clone());
        Ok(())
    }

    fn delete(&mut self, id: &str) -> Result<(), Problem> {
        self.working()?.secrets.remove(id);
        Ok(())
    }
}
