//! What is typed in the real terminal.

use std::io::{self, IsTerminal};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;

use super::{INTERVAL, Keyboard, Typed};

/// How many [`INTERVAL`]s a signal which was passed on has to take effect.
const SIGNAL_INTERVALS: usize = 10;

/// `None` if nobody can be asked.
pub(crate) fn keyboard() -> Option<Box<dyn Keyboard>> {
    let is_terminal = io::stdin().is_terminal() && io::stderr().is_terminal();
    is_terminal.then(|| Box::new(Stdin::default()) as Box<dyn Keyboard>)
}

#[derive(Default)]
struct Stdin {
    /// How the terminal was set up before it was changed.
    saved: Mutex<Option<os::Modes>>,
    background: Background,
}

impl Stdin {
    fn saved(&self) -> MutexGuard<'_, Option<os::Modes>> {
        self.saved.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Set the terminal up so that nothing is shown while it is typed.
    fn hide(&self) -> io::Result<os::Modes> {
        // NB: Held until it is changed, or else it could be restored too early.
        let mut saved = self.saved();

        if saved.is_none() {
            *saved = Some(os::modes()?);
        }

        let modes = os::modes()?;
        os::hide(&modes)?;
        Ok(modes)
    }

    fn read(&self, hidden: Option<&os::Modes>, is_over: &dyn Fn() -> bool) -> io::Result<Typed> {
        let mut line = Vec::new();

        loop {
            if is_over() {
                return Ok(Typed::Over);
            }

            let Some(read) = os::read(&self.background) else {
                continue;
            };

            let read = read?;

            if read.is_empty() {
                return Ok(Typed::End);
            }

            line.extend(read);

            if let Some(signal) = hidden.and_then(|modes| os::signal(modes, *line.last()?)) {
                self.restore();
                return Ok(pass_on(signal, is_over));
            }

            if line.pop_if(|b| *b == b'\n').is_some() {
                line.pop_if(|b| *b == b'\r');

                // NB: The error of this has what was typed in it.
                return match String::from_utf8(line) {
                    Ok(line) => Ok(Typed::Line(line)),
                    Err(_) => Err(io::ErrorKind::InvalidData.into()),
                };
            }
        }
    }
}

impl Keyboard for Stdin {
    fn read_line(&self, is_secret: bool, is_over: &dyn Fn() -> bool) -> io::Result<Typed> {
        os::discard();

        if !is_secret {
            return self.read(None, is_over);
        }

        let _restore = Restore(self);
        let modes = self.hide()?;
        self.read(Some(&modes), is_over)
    }

    fn hold(&self) {
        let mut saved = self.saved();

        if saved.is_none() {
            *saved = os::modes().ok();
        }
    }

    fn restore(&self) {
        let mut saved = self.saved();

        if let Some(modes) = saved.take() {
            _ = os::set_modes(&modes);
        }
    }
}

struct Restore<'a>(&'a Stdin);

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        self.0.restore();
    }
}

/// Do what the terminal would have if it had not been told to leave that to
/// [`Stdin::read`].
fn pass_on(signal: os::Signal, is_over: &dyn Fn() -> bool) -> Typed {
    if !os::pass_on(signal) {
        return Typed::Again;
    }

    // Without anything which handles it the program is gone by now.
    for _ in 0..SIGNAL_INTERVALS {
        if is_over() {
            break;
        }

        thread::sleep(INTERVAL);
    }

    Typed::Over
}

/// Reads on a thread of its own, for where it can't be known whether reading
/// would block.
///
/// If what is typed is given up on, the thread is left waiting for it. The next
/// one who reads gets what it was waiting for.
#[derive(Default)]
struct Background(Mutex<Option<Receiver<io::Result<Vec<u8>>>>>);

impl Background {
    /// `None` if nothing was typed for a while.
    fn read(
        &self,
        read: impl FnOnce() -> io::Result<Vec<u8>> + Send + 'static,
    ) -> Option<io::Result<Vec<u8>>> {
        let mut reading = self.0.lock().unwrap_or_else(PoisonError::into_inner);

        let receiver = match reading.take() {
            Some(receiver) => receiver,
            None => {
                let (sender, receiver) = mpsc::channel();

                let spawned = thread::Builder::new()
                    .name(String::from("fanfare keyboard"))
                    .spawn(move || sender.send(read()));

                if let Err(error) = spawned {
                    return Some(Err(error));
                }

                receiver
            }
        };

        match receiver.recv_timeout(INTERVAL) {
            Ok(read) => Some(read),
            Err(RecvTimeoutError::Disconnected) => Some(Ok(Vec::new())),
            Err(RecvTimeoutError::Timeout) => {
                *reading = Some(receiver);
                None
            }
        }
    }
}

#[cfg(unix)]
mod os {
    use std::io;
    use std::time::Duration;

    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::io::Errno;
    pub(super) use rustix::process::Signal;
    use rustix::process::kill_current_process_group;
    pub(super) use rustix::termios::Termios as Modes;
    use rustix::termios::{
        LocalModes, OptionalActions, QueueSelector, SpecialCodeIndex, tcflush, tcgetattr, tcsetattr,
    };

    use super::{Background, INTERVAL};

    pub(super) fn modes() -> io::Result<Modes> {
        Ok(tcgetattr(io::stdin())?)
    }

    pub(super) fn set_modes(modes: &Modes) -> io::Result<()> {
        Ok(tcsetattr(io::stdin(), OptionalActions::Now, modes)?)
    }

    /// Show nothing which is typed, and have the keys which send a signal end the
    /// line instead.
    ///
    /// The terminal can then be put in order before the signal does anything, such
    /// as end the program.
    pub(super) fn hide(modes: &Modes) -> io::Result<()> {
        let mut modes = modes.clone();
        let codes = &mut modes.special_codes;

        if modes.local_modes.contains(LocalModes::ISIG) {
            codes[SpecialCodeIndex::VEOL] = codes[SpecialCodeIndex::VINTR];
            codes[SpecialCodeIndex::VEOL2] = codes[SpecialCodeIndex::VSUSP];
        }

        modes
            .local_modes
            .remove(LocalModes::ISIG | LocalModes::ECHO | LocalModes::ECHONL);
        modes.local_modes.insert(LocalModes::ICANON);
        Ok(tcsetattr(io::stdin(), OptionalActions::Flush, &modes)?)
    }

    /// The signal `key` stands for.
    pub(super) fn signal(modes: &Modes, key: u8) -> Option<Signal> {
        // NB: This is how a key is said to not be there.
        if key == 0 || !modes.local_modes.contains(LocalModes::ISIG) {
            return None;
        }

        let codes = &modes.special_codes;

        if key == codes[SpecialCodeIndex::VINTR] {
            Some(Signal::INT)
        } else if key == codes[SpecialCodeIndex::VSUSP] {
            Some(Signal::TSTP)
        } else {
            None
        }
    }

    /// Send a signal to every program the terminal would have sent it to. Returns
    /// `false` if this is to go on afterwards.
    pub(super) fn pass_on(signal: Signal) -> bool {
        _ = kill_current_process_group(signal);
        signal == Signal::INT
    }

    pub(super) fn discard() {
        _ = tcflush(io::stdin(), QueueSelector::IFlush);
    }

    /// Read what was typed, up to the end of a line. Is empty at the end, and
    /// `None` if nothing was typed for a while.
    pub(super) fn read(background: &Background) -> Option<io::Result<Vec<u8>>> {
        let stdin = io::stdin();
        let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
        let timeout = timespec(INTERVAL);

        match poll(&mut fds, Some(&timeout)) {
            Ok(0) | Err(Errno::INTR) => return None,
            Ok(_) => {}
            Err(error) => return Some(Err(error.into())),
        }

        // NB: Some systems can't do this for every terminal.
        if fds.iter().any(|fd| fd.revents().contains(PollFlags::NVAL)) {
            return background.read(read_now);
        }

        match read_now() {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) =>
            {
                None
            }
            read => Some(read),
        }
    }

    /// This is not the buffer of the standard library, which could hold on to a
    /// secret.
    fn read_now() -> io::Result<Vec<u8>> {
        let mut buf = vec![0; 4096];
        let len = rustix::io::read(io::stdin(), &mut buf)?;
        buf.truncate(len);
        Ok(buf)
    }

    fn timespec(duration: Duration) -> Timespec {
        Timespec {
            tv_sec: 0,
            tv_nsec: duration.subsec_nanos().into(),
        }
    }
}

#[cfg(windows)]
mod os {
    use std::io::{self, BufRead};

    use winapi_util::HandleRef;
    use winapi_util::console;

    use super::Background;

    pub(super) type Modes = u32;
    /// Ctrl-C is told to the program whether what is typed is shown or not.
    pub(super) type Signal = ();

    const ENABLE_ECHO_INPUT: u32 = 0x4;

    pub(super) fn modes() -> io::Result<Modes> {
        console::mode(HandleRef::stdin())
    }

    pub(super) fn set_modes(modes: &Modes) -> io::Result<()> {
        console::set_mode(HandleRef::stdin(), *modes)
    }

    pub(super) fn hide(modes: &Modes) -> io::Result<()> {
        set_modes(&(modes & !ENABLE_ECHO_INPUT))
    }

    pub(super) fn signal(_: &Modes, _: u8) -> Option<Signal> {
        None
    }

    pub(super) fn pass_on((): Signal) -> bool {
        true
    }

    pub(super) fn discard() {}

    pub(super) fn read(background: &Background) -> Option<io::Result<Vec<u8>>> {
        background.read(|| {
            let mut line = Vec::new();
            io::stdin().lock().read_until(b'\n', &mut line)?;
            Ok(line)
        })
    }
}
