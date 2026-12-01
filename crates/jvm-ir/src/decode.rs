//! Bytecode decoder. Produces normalized instructions with absolute branch targets.

use jvm_codec::{ClassFile, DecodeError, Result};

#[derive(Debug, Clone)]
pub struct Insn {
    pub offset: u16,
    pub op: u8,
    pub operands: Vec<i64>,
    pub size: usize,
    /// Absolute branch target, if any.
    pub target: Option<u16>,
    pub switch_cases: Vec<(i32, u16)>,
    pub switch_default: Option<u16>,
}

fn aligned(offset: usize) -> usize {
    (4 - ((offset + 1) % 4)) % 4
}

pub fn decode(class: &ClassFile, code: &[u8]) -> Result<Vec<Insn>> {
    let mut result = Vec::new();
    let mut pos = 0usize;
    while pos < code.len() {
        let start = pos;
        let op = code[pos];
        pos += 1;
        let mut operands = Vec::new();
        let mut target = None;
        let mut switch_cases = Vec::new();
        let mut switch_default = None;

        let read_u1 = |code: &[u8], p: &mut usize| -> Result<i64> {
            let value = *code
                .get(*p)
                .ok_or(DecodeError::UnexpectedEof(*p))? as i64;
            *p += 1;
            Ok(value)
        };
        let read_u2 = |code: &[u8], p: &mut usize| -> Result<i64> {
            let hi = *code.get(*p).ok_or(DecodeError::UnexpectedEof(*p))? as i64;
            let lo = *code.get(*p + 1).ok_or(DecodeError::UnexpectedEof(*p + 1))? as i64;
            *p += 2;
            Ok((hi << 8) | lo)
        };
        let read_s2 = |code: &[u8], p: &mut usize| -> Result<i64> {
            let value = read_u2(code, p)?;
            Ok(if value >= 0x8000 { value - 0x10000 } else { value })
        };
        let read_s4 = |code: &[u8], p: &mut usize| -> Result<i64> {
            let hi = read_u2(code, p)?;
            let lo = read_u2(code, p)?;
            let value = (hi << 16) | lo;
            Ok(if value >= 0x8000_0000 {
                value - 0x1_0000_0000
            } else {
                value
            })
        };

        match op {
            // no operands
            0..=15 | 26..=53 | 59..=95 | 96..=131 | 133..=152 | 172..=177 | 190 | 191 | 194 | 195 => {}
            16 | 18 | 21..=25 | 54..=58 | 169 | 188 => {
                operands.push(read_u1(code, &mut pos)?);
            }
            17 | 19 | 20 | 178..=184 | 187 | 189 | 192 | 193 => {
                operands.push(read_u2(code, &mut pos)?);
            }
            132 => {
                operands.push(read_u1(code, &mut pos)?);
                operands.push(read_u1(code, &mut pos)? as i8 as i64);
            }
            153..=168 | 198 | 199 => {
                let delta = read_s2(code, &mut pos)?;
                target = Some((start as i64 + delta) as u16);
            }
            170 => {
                let padding = aligned(start);
                pos += padding;
                let default_delta = read_s4(code, &mut pos)?;
                let low = read_s4(code, &mut pos)? as i32;
                let high = read_s4(code, &mut pos)? as i32;
                switch_default = Some((start as i64 + default_delta) as u16);
                if high >= low {
                    let count = (high as i64 - low as i64 + 1).min(65_536);
                    for index in 0..count {
                        let delta = read_s4(code, &mut pos)?;
                        switch_cases.push((low.wrapping_add(index as i32), (start as i64 + delta) as u16));
                    }
                }
            }
            171 => {
                let padding = aligned(start);
                pos += padding;
                let default_delta = read_s4(code, &mut pos)?;
                let pairs = read_s4(code, &mut pos)?;
                switch_default = Some((start as i64 + default_delta) as u16);
                let pairs = pairs.max(0).min(65_536);
                for _ in 0..pairs {
                    let key = read_s4(code, &mut pos)? as i32;
                    let delta = read_s4(code, &mut pos)?;
                    switch_cases.push((key, (start as i64 + delta) as u16));
                }
            }
            185 | 186 => {
                operands.push(read_u2(code, &mut pos)?);
                pos += 2;
            }
            196 => {
                let widened = *code.get(pos).ok_or(DecodeError::UnexpectedEof(pos))?;
                pos += 1;
                operands.push(widened as i64);
                if widened == 132 {
                    operands.push(read_u2(code, &mut pos)?);
                    operands.push(read_s2(code, &mut pos)?);
                } else {
                    operands.push(read_u2(code, &mut pos)?);
                }
            }
            197 => {
                operands.push(read_u2(code, &mut pos)?);
                operands.push(read_u1(code, &mut pos)?);
            }
            200 | 201 => {
                let delta = read_s4(code, &mut pos)?;
                target = Some((start as i64 + delta) as u16);
            }
            _ => return Err(DecodeError::Other(format!("unknown opcode {op} at {start}"))),
        }

        if pos > code.len() {
            return Err(DecodeError::UnexpectedEof(pos));
        }

        // `newarray` is included in the no-operand-looking range above; fix it here.
        if op == 188 {
            operands.push(read_u1(code, &mut pos)?);
        }

        let _ = class;
        result.push(Insn {
            offset: start as u16,
            op,
            operands,
            size: pos - start,
            target,
            switch_cases,
            switch_default,
        });
    }
    Ok(result)
}
