//! One recording, on a thread that can be left behind.
//!
//! A system may take half a minute to open a microphone, and nothing can interrupt that. So
//! whoever gives up only says so, and the thread lets go of the microphone as soon as the
//! system answers.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    thread,
};

use tokio::sync::oneshot;

use super::{
    FRAME,
    microphone::{Open, Problem},
    take::Take,
};

/// Then a recording ends by itself, in milliseconds.
const LONGEST: u64 = 30 * 60 * 1000;
/// Between two reports, in milliseconds.
const PAUSE: u64 = 60;

const RUNS: u8 = 0;
/// The user wants it as it is.
const IS_DONE: u8 = 1;
/// Something else needs the microphone. What was said so far is kept.
const IS_INTERRUPTED: u8 = 2;
const IS_CANCELLED: u8 = 3;

/// What happens while somebody speaks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum News {
    /// How long it lasts already, and how loud it is now, from 0 to 1.
    Goes { millis: u64, level: f32 },
    /// It has ended without the user. [`Recording::finish`] returns what there is.
    HasEnded,
}

/// A recording that goes on. Dropping it throws everything away.
pub(crate) struct Recording {
    wish: Arc<AtomicU8>,
    /// Gets the file.
    end: oneshot::Receiver<Vec<u8>>,
}

/// Answers once the microphone works, or says why it does not. Nothing if the recording was
/// cancelled before that.
pub(crate) type Begun = oneshot::Receiver<Result<(), Problem>>;

impl Recording {
    /// Begins to record. `report` is called on another thread, about 16 times in a second.
    pub(crate) fn begin(open: Open, report: impl FnMut(News) + Send + 'static) -> (Self, Begun) {
        let wish = Arc::new(AtomicU8::new(RUNS));
        let (tell_begin, begun) = oneshot::channel();
        let (finish, end) = oneshot::channel();
        let told = wish.clone();
        let work = move || {
            if let Some(take) = record(&open, &told, tell_begin, report) {
                // Nobody waits for it if the app is closing.
                let _ = finish.send(take.finish());
            }
        };
        // Without a thread both channels are closed, which says enough.
        let _ = thread::Builder::new().name("voice".into()).spawn(work);
        (Self { wish, end }, begun)
    }

    /// Ends it and returns the file. Nothing if there is none, because the microphone never
    /// worked.
    pub(crate) async fn finish(mut self) -> Option<Vec<u8>> {
        self.tell(IS_DONE);
        (&mut self.end).await.ok()
    }

    /// Ends it, and [`News::HasEnded`] follows.
    pub(crate) fn interrupt(&self) {
        self.tell(IS_INTERRUPTED);
    }

    fn tell(&self, wish: u8) {
        // The first word counts.
        let _ = (self.wish).compare_exchange(RUNS, wish, Ordering::Relaxed, Ordering::Relaxed);
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.tell(IS_CANCELLED);
    }
}

/// Returns nothing if nobody wants the recording.
fn record(
    open: &Open,
    wish: &AtomicU8,
    tell_begin: oneshot::Sender<Result<(), Problem>>,
    mut report: impl FnMut(News),
) -> Option<Take> {
    let mut samples = [0; FRAME];
    let mut prepare = || {
        let take = Take::new().ok_or(Problem::Failed)?;
        let mut microphone = open()?;
        // Some say that they are open long before they give anything.
        microphone.read(&mut samples)?;
        Ok((take, microphone))
    };
    let (mut take, mut microphone) = match prepare() {
        Ok(ready) => ready,
        Err(problem) => {
            let _ = tell_begin.send(Err(problem));
            return None;
        }
    };
    if wish.load(Ordering::Relaxed) == IS_CANCELLED {
        return None;
    }
    let _ = tell_begin.send(Ok(()));
    let (mut level, mut told) = (0.0_f32, 0);
    loop {
        level = level.max(take.add(&samples));
        let millis = take.millis();
        if millis >= told + PAUSE {
            report(News::Goes { millis, level });
            (level, told) = (0.0, millis);
        }
        match wish.load(Ordering::Relaxed) {
            RUNS if millis < LONGEST => {}
            IS_DONE => return Some(take),
            IS_CANCELLED => return None,
            _ => break,
        }
        // What was said so far is not lost with the microphone.
        if let Err(problem) = microphone.read(&mut samples) {
            eprintln!("voice: the microphone has stopped: {problem:?}");
            break;
        }
    }
    drop(microphone);
    report(News::HasEnded);
    Some(take)
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Mutex,
            atomic::AtomicUsize,
            mpsc::{Receiver, Sender, channel},
        },
        time::{Duration, Instant},
    };

    use super::{super::microphone::Microphone, *};

    /// How many microphones are in use.
    #[derive(Clone, Default)]
    struct Used(Arc<AtomicUsize>);

    impl Used {
        fn is_free(&self) -> bool {
            let end = Instant::now() + Duration::from_secs(10);
            while self.0.load(Ordering::SeqCst) > 0 && Instant::now() < end {
                thread::sleep(Duration::from_millis(1));
            }
            self.0.load(Ordering::SeqCst) == 0
        }
    }

    /// Gives as many frames as it is told to, and then the problem.
    struct Scripted {
        left: usize,
        problem: Problem,
        used: Used,
    }

    impl Microphone for Scripted {
        fn read(&mut self, samples: &mut [i16; FRAME]) -> Result<(), Problem> {
            self.left = self.left.checked_sub(1).ok_or(self.problem)?;
            samples.fill(1_000);
            thread::yield_now();
            Ok(())
        }
    }

    impl Drop for Scripted {
        fn drop(&mut self) {
            self.used.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn scripted(left: usize, problem: Problem) -> (Open, Used) {
        let used = Used::default();
        let count = used.clone();
        let open = move || -> Result<Box<dyn Microphone>, Problem> {
            count.0.fetch_add(1, Ordering::SeqCst);
            let used = count.clone();
            Ok(Box::new(Scripted {
                left,
                problem,
                used,
            }))
        };
        (Arc::new(open), used)
    }

    fn listen() -> (impl FnMut(News) + Send + 'static, Receiver<News>) {
        let (tell, news) = channel();
        let report = move |one| {
            let _ = tell.send(one);
        };
        (report, news)
    }

    fn millis(file: &[u8]) -> u64 {
        super::super::take::look(file).unwrap().millis
    }

    #[tokio::test]
    async fn a_recording_tells_how_it_goes_and_becomes_a_file() {
        let (report, news) = listen();
        let (recording, begun) = Recording::begin(super::super::microphone::made_up(), report);
        assert_eq!(begun.await, Ok(Ok(())));
        let first = news.recv().unwrap();
        assert!(matches!(first, News::Goes { millis: 60, level } if level > 0.0));
        news.iter().nth(2).unwrap();
        let file = recording.finish().await.unwrap();
        let length = millis(&file);
        assert!((240..1_000).contains(&length), "{length}");
        // The user has ended it, so there is no news about the end.
        assert!(news.iter().all(|one| one != News::HasEnded));
    }

    #[tokio::test]
    async fn what_was_said_survives_the_loss_of_the_microphone() {
        let (open, used) = scripted(100, Problem::Missing);
        let (report, news) = listen();
        let (recording, begun) = Recording::begin(open, report);
        assert_eq!(begun.await, Ok(Ok(())));
        assert_eq!(news.iter().last(), Some(News::HasEnded));
        assert!(used.is_free());
        // After its end as well.
        assert_eq!(millis(&recording.finish().await.unwrap()), 2_000);
    }

    #[tokio::test]
    async fn it_ends_when_something_else_needs_the_microphone_or_after_half_an_hour() {
        let (open, used) = scripted(usize::MAX, Problem::Failed);
        let (report, news) = listen();
        let (recording, begun) = Recording::begin(open.clone(), report);
        assert_eq!(begun.await, Ok(Ok(())));
        recording.interrupt();
        assert_eq!(news.iter().last(), Some(News::HasEnded));
        assert!(used.is_free());
        assert!(recording.finish().await.is_some());

        let (report, news) = listen();
        let (recording, _begun) = Recording::begin(open, report);
        assert_eq!(news.iter().last(), Some(News::HasEnded));
        assert_eq!(millis(&recording.finish().await.unwrap()), LONGEST);
    }

    #[tokio::test]
    async fn a_problem_is_told_and_leaves_nothing() {
        for problem in [Problem::Denied, Problem::Busy] {
            let (recording, begun) = Recording::begin(Arc::new(move || Err(problem)), |_| {});
            assert_eq!(begun.await, Ok(Err(problem)));
            assert!(recording.finish().await.is_none());
        }
        // It opens and then gives nothing.
        let (open, used) = scripted(0, Problem::Missing);
        let (_recording, begun) = Recording::begin(open, |_| {});
        assert_eq!(begun.await, Ok(Err(Problem::Missing)));
        assert!(used.is_free());
    }

    #[tokio::test]
    async fn a_cancelled_recording_lets_go_of_the_microphone() {
        let (open, used) = scripted(usize::MAX, Problem::Failed);
        let (recording, begun) = Recording::begin(open.clone(), |_| {});
        assert_eq!(begun.await, Ok(Ok(())));
        drop(recording);
        assert!(used.is_free());

        // Also if the system answers only later.
        let (answer, system) = channel::<()>();
        let system = Mutex::new(system);
        let slow: Open = Arc::new(move || {
            let _ = system.lock().unwrap().recv();
            open()
        });
        let (recording, begun) = Recording::begin(slow, |_| {});
        drop(recording);
        let answer: Sender<()> = answer;
        answer.send(()).unwrap();
        assert!(begun.await.is_err());
        assert!(used.is_free());
    }
}
