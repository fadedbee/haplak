//! What a client has sent, a command at a time, with a limit on how much of one is kept.
//!
//! imap-codec's `Fragmentizer` has one limit for good, keeps the memory its longest message
//! took, and won't give back bytes it hasn't come to. [`Input`] passes it no more than a line
//! at a time, so it's empty between commands and may be replaced: by one with another limit,
//! and so that a long command's memory goes when the command does.

use imap_codec::fragmentizer::{FragmentInfo, Fragmentizer};
use std::collections::VecDeque;

pub struct Input {
    fragments: Fragmentizer,
    /// The most of a command that is kept, in bytes.
    most: u32,
    /// Whether this command has been given more.
    grown: bool,
    /// Received, but not come to yet.
    waiting: VecDeque<u8>,
}

impl Input {
    /// Keeps at most `most` bytes of each command. The rest is read, but the command isn't
    /// decoded.
    pub fn new(most: u32) -> Input {
        Input { fragments: Fragmentizer::new(most), most, grown: false, waiting: VecDeque::new() }
    }

    /// Adds bytes received: only once [`progress`](Input::progress) is `None`, or more is
    /// kept than need be.
    pub fn push(&mut self, bytes: &[u8]) {
        self.waiting.extend(bytes);
    }

    /// The command's next line or literal, or `None` if more bytes are needed.
    pub fn progress(&mut self) -> Option<FragmentInfo> {
        loop {
            if let Some(info) = self.fragments.progress() {
                return Some(info);
            }
            if self.waiting.is_empty() {
                return None;
            }
            // A command ends with a line, so nothing past its end is ever passed on.
            let line = self.waiting.iter().position(|b| *b == b'\n').map_or(self.waiting.len(), |at| at + 1);
            let line: Vec<u8> = self.waiting.drain(..line).collect();
            self.fragments.enqueue_bytes(&line);
        }
    }

    /// Goes on to the end of the command, if that has been received. Whether it has.
    pub fn complete(&mut self) -> bool {
        while self.progress().is_some() {
            if self.fragments.is_message_complete() {
                return true;
            }
        }
        false
    }

    /// The command so far, to decode.
    pub fn command(&self) -> &Fragmentizer {
        &self.fragments
    }

    /// Whether part of a command has come, once [`progress`](Input::progress) is `None`.
    pub fn begun(&self) -> bool {
        !self.fragments.message_bytes().is_empty()
    }

    /// Lets this command be `more` bytes longer, for a literal just announced. Not twice, nor
    /// if it's too long already: `false`.
    pub fn grow(&mut self, more: u32) -> bool {
        if self.grown || self.fragments.is_max_message_size_exceeded() {
            return false;
        }
        let so_far = self.fragments.message_bytes().to_vec();
        let mut longer = Fragmentizer::new(self.most.saturating_add(more));
        longer.enqueue_bytes(&so_far);
        while longer.message_bytes().len() < so_far.len() && longer.progress().is_some() {}
        self.fragments = longer;
        self.grown = true;
        true
    }

    /// Begins the next command, keeping at most `most` bytes of each from now on. What has
    /// been received past this one is kept.
    pub fn restart(&mut self, most: u32) {
        self.fragments = Fragmentizer::new(most);
        self.most = most;
        self.grown = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next(input: &mut Input) -> Option<Vec<u8>> {
        input.complete().then(|| input.command().message_bytes().to_vec())
    }

    #[test]
    fn commands_sent_together_survive_a_restart() {
        let mut input = Input::new(100);
        input.push(b"a LOGIN {3+}\r\nann x\r\nb SELECT INBOX\r\nc NO");
        assert_eq!(next(&mut input).unwrap(), b"a LOGIN {3+}\r\nann x\r\n");
        input.restart(1000);
        assert_eq!(next(&mut input).unwrap(), b"b SELECT INBOX\r\n");
        input.restart(1000);
        assert_eq!(next(&mut input), None);
        assert!(input.begun());
        input.push(b"OP\r\n");
        assert_eq!(next(&mut input).unwrap(), b"c NOOP\r\n");
        input.restart(1000);
        assert_eq!(next(&mut input), None);
        assert!(!input.begun());
    }

    #[test]
    fn no_more_than_the_limit_is_kept() {
        let mut input = Input::new(10);
        input.push(&[b'x'; 1000]);
        assert_eq!(next(&mut input), None);
        assert_eq!(input.command().message_bytes().len(), 10);
        assert!(!input.grow(1000), "part of it has gone");
        input.push(b"\r\na NOOP\r\n");
        assert!(input.complete() && input.command().is_max_message_size_exceeded());
        assert_eq!(next(&mut input).unwrap(), b"a NOOP\r\n");
    }

    #[test]
    fn one_literal_may_make_a_command_longer() {
        let mut input = Input::new(20);
        input.push(b"a APPEND x {50}\r\n");
        let announced = input.progress();
        assert!(matches!(announced, Some(FragmentInfo::Line { announcement: Some(_), .. })));
        assert!(input.grow(50) && !input.grow(50));
        // With lines inside it, and the next command behind.
        input.push(&[b"0123456\r\n".repeat(5).as_slice(), b"01234\r\nb NOOP\r\n"].concat());
        assert_eq!(next(&mut input).unwrap().len(), 17 + 50 + 2);
        assert!(!input.command().is_max_message_size_exceeded());
        input.restart(20);
        assert_eq!(next(&mut input).unwrap(), b"b NOOP\r\n");
    }
}
