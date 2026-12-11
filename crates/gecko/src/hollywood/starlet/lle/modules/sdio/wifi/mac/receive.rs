use std::collections::VecDeque;

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
pub(super) struct PioReceiveControl {
    #[bits(0)]
    pub frame_ready: bool,
    #[bits(1)]
    pub data_ready: bool,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Pending(Vec<u8>),
    Reading(std::vec::IntoIter<u8>),
}

#[derive(Default)]
pub(super) struct Receive {
    state: State,
    queue: VecDeque<Vec<u8>>,
}

impl Receive {
    pub(super) fn idle(&self) -> bool {
        matches!(self.state, State::Idle)
    }

    pub(super) fn control(&self) -> PioReceiveControl {
        PioReceiveControl::zeroed()
            .with_frame_ready(matches!(self.state, State::Pending(_)))
            .with_data_ready(matches!(self.state, State::Reading(_)))
    }

    pub(super) fn push(&mut self, frame: Vec<u8>) -> bool {
        self.queue.push_back(frame);
        self.advance()
    }

    pub(super) fn set_control(&mut self, control: PioReceiveControl) -> bool {
        if control.frame_ready()
            && let State::Pending(frame) = &mut self.state
        {
            self.state = State::Reading(std::mem::take(frame).into_iter());
        }

        control.data_ready() && self.finish()
    }

    pub(super) fn read(&mut self, data: &mut [u8]) -> bool {
        let State::Reading(frame) = &mut self.state else {
            tracing::error!("Wi-Fi PIO receive data read without a ready frame");
            return false;
        };

        data.fill_with(|| frame.next().unwrap_or(0));

        frame.as_slice().is_empty() && self.finish()
    }

    fn finish(&mut self) -> bool {
        self.state = State::Idle;
        self.advance()
    }

    fn advance(&mut self) -> bool {
        if !self.idle() {
            return false;
        }

        let Some(frame) = self.queue.pop_front() else {
            return false;
        };

        self.state = State::Pending(frame);
        true
    }
}
