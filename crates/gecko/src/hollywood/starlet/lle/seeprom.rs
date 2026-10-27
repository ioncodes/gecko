use super::regs::Gpio1Out;

pub(super) const SIZE: usize = 256;
const WORDS: usize = SIZE / size_of::<u16>();
const COMMAND_BITS: u32 = 10;
const WRITE_ENABLE: u8 = 0xC0;
const WRITE_DISABLE: u8 = 0x00;

#[chapa::bitenum]
#[derive(Debug, PartialEq, Eq)]
enum Operation {
    Extended = 0,
    Write = 1,
    Read = 2,
    #[fallback]
    Erase = 3,
}

#[chapa::bitfield(u16, order = lsb0)]
#[derive(Copy, Clone)]
struct Command {
    #[bits(0..=7)]
    pub address: u8,
    #[bits(8..=9)]
    pub operation: Operation,
}

#[derive(Copy, Clone)]
enum State {
    Idle,
    Command {
        raw: u16,
        bits: u32,
    },
    Read {
        command: Command,
        word: u16,
        remaining: u32,
    },
    Write {
        command: Command,
        index: usize,
        word: u16,
        remaining: u32,
    },
    Done {
        command: Command,
    },
}

pub(super) struct Seeprom {
    words: [u16; WORDS],
    state: State,
    clock: bool,
    output: bool,
    write_enabled: bool,
}

impl Seeprom {
    pub(super) fn new(data: &[u8; SIZE]) -> Self {
        let (words, _) = data.as_chunks();

        Self {
            words: std::array::from_fn(|i| u16::from_be_bytes(words[i])),
            state: State::Idle,
            clock: false,
            output: false,
            write_enabled: false,
        }
    }

    pub(super) fn output(&self) -> bool {
        self.output
    }

    pub(super) fn write(&mut self, pins: Gpio1Out) {
        let rising = pins.seeprom_clock() && !self.clock;
        self.clock = pins.seeprom_clock();

        if !pins.seeprom_select() {
            self.state = State::Idle;
            self.output = false;
            return;
        }

        if rising {
            self.state = self.shift(pins.seeprom_data());
        }
    }

    fn shift(&mut self, data: bool) -> State {
        match self.state {
            State::Idle if data => State::Command { raw: 0, bits: 0 },
            State::Idle => {
                self.output = true;
                State::Idle
            }
            State::Command { raw, bits } => {
                let raw = (raw << 1) | u16::from(data);
                let bits = bits + 1;

                if bits < COMMAND_BITS {
                    State::Command { raw, bits }
                } else {
                    self.execute(Command::from_raw(raw))
                }
            }
            State::Read {
                command,
                word,
                remaining,
            } => {
                self.output = word.leading_zeros() == 0;

                if remaining > 1 {
                    State::Read {
                        command,
                        word: word << 1,
                        remaining: remaining - 1,
                    }
                } else {
                    State::Done { command }
                }
            }
            State::Write {
                command,
                index,
                word,
                remaining,
            } => {
                let word = (word << 1) | u16::from(data);

                if remaining > 1 {
                    return State::Write {
                        command,
                        index,
                        word,
                        remaining: remaining - 1,
                    };
                }

                if self.write_enabled {
                    self.words[index] = word;
                }

                State::Done { command }
            }
            State::Done { command } => panic!("unsupported SEEPROM clocks after command {:#05X}", command.raw()),
        }
    }

    fn execute(&mut self, command: Command) -> State {
        match command.operation() {
            Operation::Extended => {
                match command.address() {
                    WRITE_ENABLE => self.write_enabled = true,
                    WRITE_DISABLE => self.write_enabled = false,
                    _ => panic!("unsupported SEEPROM command {:#05X}", command.raw()),
                }

                State::Done { command }
            }
            Operation::Read => State::Read {
                command,
                word: self.words[word_index(command)],
                remaining: u16::BITS,
            },
            Operation::Write => State::Write {
                command,
                index: word_index(command),
                word: 0,
                remaining: u16::BITS,
            },
            Operation::Erase => panic!("unsupported SEEPROM command {:#05X}", command.raw()),
        }
    }
}

fn word_index(command: Command) -> usize {
    let index = usize::from(command.address());
    assert!(
        index < WORDS,
        "SEEPROM word address {:#04X} is out of range",
        command.address()
    );

    index
}
