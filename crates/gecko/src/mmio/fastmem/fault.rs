#[cfg(unix)]
mod unix;

#[cfg(windows)]
mod windows;

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
use std::cell::Cell;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
use std::ptr;

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
use crate::jit_backend::{FaultError, FaultResult, Jit};
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
use jit_gir::Frontend;

#[derive(Clone, Default)]
pub(crate) struct Registers {
    pub pc: u64,
    // x64 register encoding order or ARM x0..x30 and SP.
    pub gpr: [u64; 32],
}

#[cfg(target_arch = "aarch64")]
const ARM64_LR: usize = 30;

#[cfg(target_arch = "x86_64")]
const X64_RSP: usize = 4;

pub(super) fn install() -> bool {
    #[cfg(windows)]
    return windows::install();
    #[cfg(unix)]
    return unix::install();
}

#[cfg(unix)]
pub(crate) fn prepare_thread() -> bool {
    unix::prepare_thread()
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
type Dispatch = fn(*const (), *const u8, *const u8) -> Result<FaultResult, FaultError>;

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[derive(Clone, Copy)]
struct ActiveJit {
    jit: *const (),
    dispatch: Dispatch,
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
thread_local! {
    static ACTIVE: Cell<Option<ActiveJit>> = const { Cell::new(None) };
    static HANDLING: Cell<bool> = const { Cell::new(false) };
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(crate) struct ActiveGuard {
    previous: Option<ActiveJit>,
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        ACTIVE.with(|active| active.set(self.previous));
    }
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub(crate) fn enter<F: Frontend>(jit: &Jit<'_, F>) -> ActiveGuard {
    let active = ActiveJit {
        jit: ptr::from_ref(jit).cast(),
        dispatch: dispatch::<F>,
    };

    ActiveGuard {
        previous: ACTIVE.with(|current| current.replace(Some(active))),
    }
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn dispatch<F: Frontend>(
    jit: *const (),
    instruction_address: *const u8,
    fault_address: *const u8,
) -> Result<FaultResult, FaultError> {
    unsafe { &*jit.cast::<Jit<'static, F>>() }.handle_fault(instruction_address, fault_address)
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn handle(fault_address: usize, registers: &mut Registers) -> bool {
    let Ok(Some(active)) = ACTIVE.try_with(Cell::get) else {
        return false;
    };

    if HANDLING.with(|handling| handling.replace(true)) {
        return false;
    }

    let instruction_address = registers.pc as usize;
    let result = (active.dispatch)(active.jit, instruction_address as *const u8, fault_address as *const u8);
    HANDLING.with(|handling| handling.set(false));
    let result = result.unwrap_or_else(|error| fatal(instruction_address, fault_address, &format!("JIT {error:?}")));

    match result {
        FaultResult::Handled => true,
        FaultResult::Redirect { target, return_address } => {
            #[cfg(target_arch = "x86_64")]
            {
                registers.gpr[X64_RSP] -= 8;
                unsafe { (registers.gpr[X64_RSP] as *mut u64).write(return_address as u64) };
            }
            #[cfg(target_arch = "aarch64")]
            {
                registers.gpr[ARM64_LR] = return_address as u64;
            }
            registers.pc = target as u64;
            true
        }
        FaultResult::NotOurs => false,
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
fn handle(_fault_address: usize, _registers: &mut Registers) -> bool {
    false
}

#[cold]
pub(crate) fn fatal(pc: usize, address: usize, reason: &str) -> ! {
    eprintln!("unsupported fastmem fault: host PC={pc:#x}, address={address:#x}: {reason}");
    std::process::abort()
}
