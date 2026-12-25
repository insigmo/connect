//! Runs blocking work on a thread of its own, away from the network tasks.

use std::{io, thread};

use tokio::sync::{mpsc, oneshot};

use crate::Error;

enum Task<T> {
    Run(Box<dyn FnOnce(&mut T) + Send>),
    Close(oneshot::Sender<()>),
}

/// Owns a `T` and runs jobs on it one after the other, in the order in which
/// they were given.
pub(crate) struct Worker<T> {
    tasks: mpsc::UnboundedSender<Task<T>>,
}

impl<T: Send + 'static> Worker<T> {
    pub(crate) fn start(name: &str, mut value: T) -> io::Result<Self> {
        let (tasks, mut queue) = mpsc::unbounded_channel();
        thread::Builder::new().name(name.into()).spawn(move || {
            while let Some(task) = queue.blocking_recv() {
                match task {
                    Task::Run(job) => job(&mut value),
                    Task::Close(done) => {
                        drop(value);
                        let _ = done.send(());
                        return;
                    }
                }
            }
        })?;
        Ok(Self { tasks })
    }

    /// Runs `job` and waits for its result. If the caller stops waiting, the
    /// job still runs to its end.
    pub(crate) async fn run<R: Send + 'static>(
        &self,
        job: impl FnOnce(&mut T) -> R + Send + 'static,
    ) -> Result<R, Error> {
        let (reply, result) = oneshot::channel();
        self.post(move |value| {
            let _ = reply.send(job(value));
        });
        result.await.map_err(|_| Error::Stopped)
    }

    /// Gives the thread a job without waiting for it.
    pub(crate) fn post(&self, job: impl FnOnce(&mut T) + Send + 'static) {
        // After closing there is nothing left to do the job on.
        let _ = self.tasks.send(Task::Run(Box::new(job)));
    }

    /// Finishes the jobs given so far and drops the value. Later jobs fail with
    /// [`Error::Stopped`].
    pub(crate) async fn close(&self) {
        let (done, closed) = oneshot::channel();
        if self.tasks.send(Task::Close(done)).is_ok() {
            let _ = closed.await;
        }
    }
}
