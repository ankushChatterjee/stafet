use tokio::signal::unix::{Signal, SignalKind, signal};

/// Being told to stop: Ctrl-C, or the SIGTERM that systemd, Docker and
/// `kill` send. Every long-running command waits on this one.
pub struct StopSignal {
    int: Signal,
    term: Signal,
}

impl StopSignal {
    /// From now on neither signal ends the process by itself.
    pub fn listen() -> std::io::Result<Self> {
        Ok(Self {
            int: signal(SignalKind::interrupt())?,
            term: signal(SignalKind::terminate())?,
        })
    }

    pub async fn recv(&mut self) {
        tokio::select! {
            _ = self.int.recv() => {}
            _ = self.term.recv() => {}
        }
    }
}
