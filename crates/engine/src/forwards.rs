//! The port forwards of a session. They outlast a connection, and start again with the next one.

use std::future::pending;

use tokio::sync::mpsc;

use crate::{Forward, ForwardProgress, ForwardReports, Forwarder};

/// A forward and how it is doing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionForward {
    /// Differs for every forward that a session ever had.
    pub id: u64,
    pub forward: Forward,
    pub progress: ForwardProgress,
}

#[derive(Default)]
pub(crate) struct Forwards {
    list: Vec<SessionForward>,
    /// While connected.
    running: Option<Running>,
}

struct Running {
    forwarder: Forwarder,
    /// Of this connection only, so that nothing late arrives from the one before.
    sender: ForwardReports,
    reports: mpsc::UnboundedReceiver<(u64, ForwardProgress)>,
}

impl Forwards {
    pub(crate) fn list(&self) -> Vec<SessionForward> {
        self.list.clone()
    }

    pub(crate) fn add(&mut self, id: u64, forward: Forward) {
        self.list.push(SessionForward {
            id,
            forward,
            progress: ForwardProgress::default(),
        });
        self.start(id);
    }

    pub(crate) fn remove(&mut self, id: u64) {
        self.list.retain(|known| known.id != id);
        if let Some(running) = &self.running {
            running.forwarder.stop(id);
        }
    }

    pub(crate) fn restart(&mut self, id: u64) {
        let Some(known) = self.list.iter_mut().find(|known| known.id == id) else {
            return;
        };
        known.progress = ForwardProgress::default();
        if let Some(running) = &self.running {
            running.forwarder.stop(id);
            self.start(id);
        }
    }

    fn start(&self, id: u64) {
        if let Some(running) = &self.running
            && let Some(known) = self.list.iter().find(|known| known.id == id)
        {
            let (forward, reports) = (known.forward.clone(), running.sender.clone());
            running.forwarder.start(id, forward, reports);
        }
    }

    pub(crate) fn connected(&mut self, forwarder: Forwarder) {
        let (sender, reports) = mpsc::unbounded_channel();
        self.running = Some(Running {
            forwarder,
            sender,
            reports,
        });
        for known in &self.list {
            self.start(known.id);
        }
    }

    pub(crate) fn disconnected(&mut self) {
        self.running = None;
        for known in &mut self.list {
            known.progress = ForwardProgress::default();
        }
    }

    /// Returns after something has changed. Losing the race in `select!` loses nothing.
    pub(crate) async fn changed(&mut self) {
        let Some(running) = &mut self.running else {
            return pending().await;
        };
        let Some(first) = running.reports.recv().await else {
            return pending().await;
        };
        // A web page opens many connections at once.
        let mut next = Some(first);
        while let Some((id, progress)) = next {
            if let Some(known) = self.list.iter_mut().find(|known| known.id == id) {
                known.progress = progress;
            }
            next = running.reports.try_recv().ok();
        }
    }
}
