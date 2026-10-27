use std::time::{Duration, Instant};

use crate::scheduler;
use crate::system::{System, SystemId};

const MAX_LAG: Duration = Duration::from_millis(100);

#[derive(Default)]
pub struct FramePacer {
    deadline: Option<Instant>,
}

impl FramePacer {
    pub fn reset(&mut self) {
        self.deadline = None;
    }

    pub fn frame_delay<const SYSTEM: SystemId>(&mut self, sys: &System<SYSTEM>, start_cycles: u64) -> Duration {
        if sys.audio_sink.has_buffered_audio() {
            self.reset();
            return Duration::ZERO;
        }

        let emulated_cycles = sys.scheduler.cycles.saturating_sub(start_cycles);
        self.advance(scheduler::cycles_to_duration(SYSTEM, emulated_cycles))
    }

    fn advance(&mut self, emulated: Duration) -> Duration {
        let now = Instant::now();
        let deadline = self.deadline.map_or(now, |previous| previous + emulated);
        let deadline = if now > deadline + MAX_LAG { now } else { deadline };

        self.deadline = Some(deadline);
        deadline.saturating_duration_since(now)
    }
}
