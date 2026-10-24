pub type Address = u32;

// Mostly compatibility bullshit since upgrading chipi

#[macro_export]
macro_rules! handler_table {
    (
        $($decoder:ident)::+, $handler:ty, $system:ident, $($handlers:ident)::+;
        groups { $($group:ident { $($op:ident)* })* }
        singles { $($single:ident: $single_op:ident)* }
    ) => {{
        use $($decoder)::+::{opcode, OPCODE_COUNT};
        use $($handlers)::+ as handlers;
        let mut table = [handlers::invalid::<$system> as $handler; OPCODE_COUNT];
        $($(table[opcode::$op] = handlers::$group::<{ opcode::$op }, $system>;)*)*
        $(table[opcode::$single_op] = handlers::$single::<$system>;)*
        &{ table }
    }};
}
