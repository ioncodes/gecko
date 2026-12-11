pub fn disassemble_ppc(data: &[u8], start: usize) {
    let mut offset = start;
    while offset + 4 <= data.len() {
        let word = u32::from_be_bytes(data[offset..offset + 4].try_into().unwrap());
        let addr = offset as u32;

        match disasm::decode_gekko(word) {
            Some(instr) => println!("{:08X}  {:08X}  {}", addr, word, instr),
            None => println!("{:08X}  {:08X}  .long {:#010x}", addr, word, word),
        }

        offset += 4;
    }
}

pub fn disassemble_dsp(data: &[u8], start: usize) {
    // start is a word address; convert to byte offset
    let mut offset = start * 2;
    while offset + 2 <= data.len() {
        let word = u16::from_be_bytes(data[offset..offset + 2].try_into().unwrap());
        let next = data
            .get(offset + 2..offset + 4)
            .map_or(0, |c| u16::from_be_bytes(c.try_into().unwrap()));
        let addr = (offset / 2) as u32;

        match disasm::decode_dsp(word, next).filter(|&(_, words)| offset + words as usize * 2 <= data.len()) {
            Some((instr, words)) => {
                let bytes_consumed = words as usize * 2;
                let hex_parts: Vec<_> = data[offset..offset + bytes_consumed]
                    .chunks_exact(2)
                    .map(|c| format!("{:04x}", u16::from_be_bytes(c.try_into().unwrap())))
                    .collect();
                println!("{:04x}  {:9}  {}", addr, hex_parts.join(" "), instr);
                offset += bytes_consumed;
            }
            None => {
                println!("{:04x}  {:04x}      .word  {:#06x}", addr, word, word);
                offset += 2;
            }
        }
    }
}
