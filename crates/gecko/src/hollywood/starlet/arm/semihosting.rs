pub(super) const ARM_SEMIHOSTING: u32 = 0x12_3456;
pub(super) const THUMB_SEMIHOSTING: u8 = 0xAB;

const SYS_WRITEC: u32 = 0x03;
const SYS_WRITE0: u32 = 0x04;
const STRING_LIMIT: u32 = 0x1000;

pub(super) fn output(operation: u32, parameter: u32, mut read8: impl FnMut(u32) -> u8) -> Option<Vec<u8>> {
    let (length, terminated) = match operation {
        SYS_WRITEC => (1, false),
        SYS_WRITE0 => (STRING_LIMIT, true),
        _ => {
            tracing::error!(
                operation = format!("{operation:#04X}"),
                parameter = format!("{parameter:08X}"),
                "unhandled Starlet semihosting call"
            );
            return None;
        }
    };

    let bytes = (0..length)
        .map(|offset| read8(parameter.wrapping_add(offset)))
        .take_while(|&byte| !terminated || byte != 0)
        .collect();

    Some(bytes)
}
