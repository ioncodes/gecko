use std::collections::VecDeque;

pub(super) const STEPS_PER_MICROSECOND: u64 = 243;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Event {
    TimerAlarm,
    NandCompletion,
    Beacon,
    NetworkPoll,
}

#[derive(Clone, Copy)]
struct ScheduledEvent {
    deadline: u64,
    event: Event,
}

pub(super) struct Scheduler {
    steps: u64,
    next_deadline: u64,
    events: VecDeque<ScheduledEvent>,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self {
            steps: 0,
            next_deadline: u64::MAX,
            events: VecDeque::new(),
        }
    }
}

impl Scheduler {
    #[inline(always)]
    pub(super) fn now(&self) -> u64 {
        self.steps
    }

    #[inline(always)]
    pub(super) fn advance(&mut self, steps: u64) {
        self.steps += steps;
    }

    #[inline(always)]
    pub(super) fn due(&self) -> bool {
        self.steps >= self.next_deadline
    }

    pub(super) fn steps_until_next(&self) -> u64 {
        self.next_deadline.saturating_sub(self.steps)
    }

    pub(super) fn is_scheduled(&self, event: Event) -> bool {
        self.events.iter().any(|scheduled| scheduled.event == event)
    }

    pub(super) fn schedule_in(&mut self, delay: u64, event: Event) {
        let deadline = self.steps + delay;
        let position = self.events.partition_point(|scheduled| scheduled.deadline <= deadline);

        self.events.insert(position, ScheduledEvent { deadline, event });
        self.next_deadline = self.next_deadline.min(deadline);
    }

    pub(super) fn cancel(&mut self, event: Event) {
        self.events.retain(|scheduled| scheduled.event != event);
        self.refresh_deadline();
    }

    pub(super) fn poll(&mut self) -> Option<Event> {
        if !self.due() {
            return None;
        }

        let event = self.events.pop_front()?.event;
        self.refresh_deadline();

        Some(event)
    }

    fn refresh_deadline(&mut self) {
        self.next_deadline = self.events.front().map_or(u64::MAX, |scheduled| scheduled.deadline);
    }
}
