mod transform;

use std::cell::Cell;
use std::mem::offset_of;

use jit_gir::{
    Condition, Frontend, FunctionBuilder, Guest, GuestLayoutBuilder, GuestMem, HostFunctions, Opcode, Slot, Type, Value,
};

use super::{ParserKey, ResolvedArray, TEXGEN_COUNT};
use crate::flipper::gx::constants::*;
use crate::flipper::gx::regs::{AttributeType, ColorFormat, ComponentFormat, NrmCount};
use crate::host::DrawVertex;

const FLOAT_SIZE: usize = size_of::<f32>();
const BYTE_NORMAL_SCALE: f32 = 1.0 / 64.0;
const WORD_NORMAL_SCALE: f32 = 1.0 / 16384.0;
const NBT_EXTRA_INDICES: u64 = 2;

struct ColorField {
    shift: u64,
    width: u32,
}

const fn field(shift: u64, width: u32) -> ColorField {
    ColorField { shift, width }
}

const RGB565: [ColorField; 3] = [field(11, 5), field(5, 6), field(0, 5)];
const RGB8: [ColorField; 3] = [field(16, 8), field(8, 8), field(0, 8)];
const RGBX8: [ColorField; 3] = [field(24, 8), field(16, 8), field(8, 8)];
const RGBA4: [ColorField; 4] = [field(12, 4), field(8, 4), field(4, 4), field(0, 4)];
const RGBA6: [ColorField; 4] = [field(18, 6), field(12, 6), field(6, 6), field(0, 6)];
const RGBA8: [ColorField; 4] = [field(24, 8), field(16, 8), field(8, 8), field(0, 8)];

const LANE_BITS: u8 = 2;
const VECTOR_SIZE: u32 = 16;
const PAIR_SIZE: u32 = 8;
const VECTOR_LANES: usize = 3;
const COLOR_LANES: usize = 4;

const fn selector(lanes: [u8; 4]) -> u8 {
    lanes[0] | lanes[1] << LANE_BITS | lanes[2] << (2 * LANE_BITS) | lanes[3] << (3 * LANE_BITS)
}

#[repr(C)]
pub(super) struct ParserState {
    pub(super) data: *const u8,
    pub(super) out: *mut DrawVertex,
    pub(super) xf: *const u32,
    pub(super) arrays: *const ResolvedArray,
    pub(super) remaining: u32,
}

struct Slots {
    data: Slot,
    out: Slot,
    xf: Slot,
    arrays: Slot,
    remaining: Slot,
}

pub(super) struct VertexFrontend {
    guest: Guest,
    slots: Slots,
    pub(super) key: Cell<ParserKey>,
}

impl VertexFrontend {
    pub(super) fn new() -> Self {
        let mut layout = GuestLayoutBuilder::new();

        let slots = Slots {
            data: layout.add_slot("data", Type::I64, offset_of!(ParserState, data)),
            out: layout.add_slot("out", Type::I64, offset_of!(ParserState, out)),
            xf: layout.add_slot("xf", Type::I64, offset_of!(ParserState, xf)),
            arrays: layout.add_slot("arrays", Type::I64, offset_of!(ParserState, arrays)),
            remaining: layout.add_slot("remaining", Type::I32, offset_of!(ParserState, remaining)),
        };

        Self {
            guest: Guest {
                layout: layout.build(),
                host_functions: HostFunctions::new(),
                memory: None,
            },
            slots,
            key: Cell::default(),
        }
    }
}

struct Decoder<'a> {
    builder: &'a mut FunctionBuilder,
    data: Value,
    offset: u64,
    out: Value,
    xf: Value,
    arrays: Value,
}

impl Decoder<'_> {
    fn address(&mut self, base: Value, offset: u64) -> Value {
        if offset == 0 {
            return base;
        }

        let offset = self.builder.iconst(Type::I64, offset);
        self.builder.iadd(base, offset)
    }

    fn load(&mut self, ty: Type, size: u32, base: Value, offset: u64) -> Value {
        let address = self.address(base, offset);
        self.builder.load_host(ty, size, address)
    }

    fn constant(&mut self, value: f32) -> Value {
        let bits = self.builder.iconst(Type::I32, value.to_bits() as u64);
        self.builder.float_unary(Opcode::Bitcast, Type::F32, bits)
    }

    fn splat(&mut self, value: Value) -> Value {
        self.builder.shuffle(value, value, selector([0, 0, 0, 0]))
    }

    fn pack(&mut self, [x, y, z, w]: [Value; 4]) -> Value {
        let low = self.builder.shuffle(x, y, selector([0, 0, 0, 0]));
        let high = self.builder.shuffle(z, w, selector([0, 0, 0, 0]));
        self.builder.shuffle(low, high, selector([0, 2, 0, 2]))
    }

    fn store_vertex(&mut self, outputs: &[(usize, Value, usize)]) {
        let mut end = 0;

        for &(field, value, lanes) in outputs {
            assert_eq!(field, end, "vertex outputs must cover DrawVertex in field order");
            end = field + lanes * FLOAT_SIZE;

            let address = self.address(self.out, field as u64);

            if end < size_of::<DrawVertex>() {
                self.builder.store_host(VECTOR_SIZE, address, value);
                continue;
            }

            self.builder.store_host(PAIR_SIZE, address, value);
            let last = self.builder.extract_lane(value, 2);
            let address = self.address(self.out, (field + 2 * FLOAT_SIZE) as u64);
            self.builder.store_host(FLOAT_SIZE as u32, address, last);
        }

        assert_eq!(end, size_of::<DrawVertex>(), "vertex outputs must cover DrawVertex");
    }

    fn stream_byte(&mut self) -> Value {
        let value = self.load(Type::I32, 1, self.data, self.offset);
        self.offset += 1;
        value
    }

    fn indexed(&mut self, array: usize, index: Value) -> Value {
        let entry = (array * size_of::<ResolvedArray>()) as u64;
        let base = self.load(
            Type::I64,
            8,
            self.arrays,
            entry + offset_of!(ResolvedArray, host_base) as u64,
        );
        let stride = self.load(
            Type::I64,
            4,
            self.arrays,
            entry + offset_of!(ResolvedArray, stride) as u64,
        );
        let index = self.builder.zext(Type::I64, index);
        let offset = self.builder.imul(index, stride);
        self.builder.iadd(base, offset)
    }

    fn attribute(
        &mut self,
        attribute: AttributeType,
        array: usize,
        direct_size: usize,
        extra_indices: u64,
    ) -> Option<(Value, u64)> {
        match attribute {
            AttributeType::None => None,
            AttributeType::Direct => {
                let source = (self.data, self.offset);
                self.offset += direct_size as u64;
                Some(source)
            }
            AttributeType::Index8 => {
                let index = self.stream_byte();
                self.offset += extra_indices;
                Some((self.indexed(array, index), 0))
            }
            AttributeType::Index16 => {
                let raw = self.load(Type::I32, 2, self.data, self.offset);
                let index = self.builder.bswap(raw, 2);
                self.offset += (1 + extra_indices) * 2;
                Some((self.indexed(array, index), 0))
            }
        }
    }

    fn component(&mut self, base: Value, offset: u64, format: ComponentFormat, scale: f32) -> Value {
        let size = format.size() as u32;
        let raw = self.load(Type::I32, size, base, offset);
        let raw = if size > 1 { self.builder.bswap(raw, size) } else { raw };

        if format == ComponentFormat::F32 {
            return self.builder.float_unary(Opcode::Bitcast, Type::F32, raw);
        }

        let value = match format {
            ComponentFormat::S8 | ComponentFormat::S16 => self.builder.sign_extend_inreg(raw, size * 8),
            _ => raw,
        };
        let value = self.builder.float_unary(Opcode::FfromSint, Type::F32, value);
        let scale = self.constant(scale);
        self.builder.float_binary(Opcode::Fmul, value, scale)
    }

    fn vector<const N: usize>(
        &mut self,
        source: (Value, u64),
        format: ComponentFormat,
        count: usize,
        scale: f32,
    ) -> [Value; N] {
        let (base, offset) = source;
        let zero = self.constant(0.0);
        let step = format.size() as u64;

        std::array::from_fn(|index| {
            if index < count {
                self.component(base, offset + index as u64 * step, format, scale)
            } else {
                zero
            }
        })
    }

    fn color(&mut self, source: (Value, u64), format: ColorFormat) -> Value {
        let (base, offset) = source;

        let raw = match format.data_size() {
            3 => {
                let high = self.load(Type::I32, 2, base, offset);
                let high = self.builder.bswap(high, 2);
                let low = self.load(Type::I32, 1, base, offset + 2);
                let eight = self.builder.iconst(Type::I32, 8);
                let high = self.builder.shl(high, eight);
                self.builder.bor(high, low)
            }
            size => {
                let raw = self.load(Type::I32, size as u32, base, offset);
                self.builder.bswap(raw, size as u32)
            }
        };

        let fields: &[ColorField] = match format {
            ColorFormat::Rgb565 => &RGB565,
            ColorFormat::Rgb8 => &RGB8,
            ColorFormat::Rgbx8 => &RGBX8,
            ColorFormat::Rgba4 => &RGBA4,
            ColorFormat::Rgba6 => &RGBA6,
            ColorFormat::Rgba8 => &RGBA8,
        };

        let one = self.constant(1.0);
        let mut channels = [one; 4];
        let mut maxima = [one; 4];

        for ((channel, maximum), field) in channels.iter_mut().zip(&mut maxima).zip(fields) {
            let largest = (1u32 << field.width) - 1;
            let shift = self.builder.iconst(Type::I32, field.shift);
            let mask = self.builder.iconst(Type::I32, largest as u64);
            let value = self.builder.lshr(raw, shift);
            let value = self.builder.band(value, mask);
            *channel = self.builder.float_unary(Opcode::FfromSint, Type::F32, value);
            *maximum = self.constant(largest as f32);
        }

        let channels = self.pack(channels);
        let maxima = self.pack(maxima);
        self.builder.float_binary(Opcode::Fdiv, channels, maxima)
    }

    fn vertex(&mut self, key: &ParserKey) {
        let vcd_lo = key.vertex.vcd_lo();
        let vcd_hi = key.vertex.vcd_hi();
        let vat_a = key.vertex.vat_a();
        let vat_b = key.vertex.vat_b();
        let vat_c = key.vertex.vat_c();

        let position_matrix = self.position_matrix(vcd_lo.pos_nrm_mtx_idx());

        let streamed = [
            vcd_lo.tex0_mtx_idx(),
            vcd_lo.tex1_mtx_idx(),
            vcd_lo.tex2_mtx_idx(),
            vcd_lo.tex3_mtx_idx(),
            vcd_lo.tex4_mtx_idx(),
            vcd_lo.tex5_mtx_idx(),
            vcd_lo.tex6_mtx_idx(),
            vcd_lo.tex7_mtx_idx(),
        ];
        let texture_matrices = streamed.map(|streamed| streamed.then(|| self.stream_byte()));

        let scale = |shift: u8| 1.0 / (1u32 << shift) as f32;
        let zero = self.constant(0.0);
        let one = self.constant(1.0);

        let source = self.attribute(vcd_lo.position(), ARRAY_POS, vat_a.pos_data_size(), 0);
        let [x, y, z] = match source {
            Some(source) => self.vector(
                source,
                vat_a.pos_fmt(),
                vat_a.pos_cnt().components(),
                scale(vat_a.pos_shift()),
            ),
            None => [zero; 3],
        };
        let position = self.pack([x, y, z, one]);

        let normal_format = vat_a.nrm_fmt();
        let normal_scale = match normal_format {
            ComponentFormat::U8 | ComponentFormat::S8 => BYTE_NORMAL_SCALE,
            ComponentFormat::U16 | ComponentFormat::S16 => WORD_NORMAL_SCALE,
            ComponentFormat::F32 => 1.0,
        };
        let extra_indices = if vat_a.nrm_index3() && vat_a.nrm_cnt() == NrmCount::Nbt {
            NBT_EXTRA_INDICES
        } else {
            0
        };
        let source = self.attribute(vcd_lo.normal(), ARRAY_NRM, vat_a.nrm_data_size(), extra_indices);
        let [x, y, z] = match source {
            Some(source) => self.vector(source, normal_format, 3, normal_scale),
            None => [zero, zero, one],
        };
        let normal = self.pack([x, y, z, one]);

        let colors = [
            (
                vcd_lo.color0(),
                vat_a.clr0_fmt(),
                ARRAY_CLR0,
                offset_of!(DrawVertex, color0),
            ),
            (
                vcd_lo.color1(),
                vat_a.clr1_fmt(),
                ARRAY_CLR1,
                offset_of!(DrawVertex, color1),
            ),
        ];

        let colors = colors.map(|(attribute, format, array, field)| {
            let color = match self.attribute(attribute, array, format.data_size(), 0) {
                Some(source) => self.color(source, format),
                None => self.splat(one),
            };
            (field, color)
        });

        let attributes = [
            vcd_hi.tex0(),
            vcd_hi.tex1(),
            vcd_hi.tex2(),
            vcd_hi.tex3(),
            vcd_hi.tex4(),
            vcd_hi.tex5(),
            vcd_hi.tex6(),
            vcd_hi.tex7(),
        ];
        let formats = [
            vat_a.tex0_fmt(),
            vat_b.tex1_fmt(),
            vat_b.tex2_fmt(),
            vat_b.tex3_fmt(),
            vat_b.tex4_fmt(),
            vat_c.tex5_fmt(),
            vat_c.tex6_fmt(),
            vat_c.tex7_fmt(),
        ];
        let shifts = [
            vat_a.tex0_shift(),
            vat_b.tex1_shift(),
            vat_b.tex2_shift(),
            vat_b.tex3_shift(),
            vat_c.tex4_shift(),
            vat_c.tex5_shift(),
            vat_c.tex6_shift(),
            vat_c.tex7_shift(),
        ];
        let counts = [
            vat_a.tex0_cnt(),
            vat_b.tex1_cnt(),
            vat_b.tex2_cnt(),
            vat_b.tex3_cnt(),
            vat_b.tex4_cnt(),
            vat_c.tex5_cnt(),
            vat_c.tex6_cnt(),
            vat_c.tex7_cnt(),
        ];

        let mut texcoords = [None; TEXGEN_COUNT];

        for (index, texcoord) in texcoords.iter_mut().enumerate() {
            let count = counts[index].components();
            let format = formats[index];
            let source = self.attribute(attributes[index], ARRAY_TEX0 + index, count * format.size(), 0);
            *texcoord = source.map(|source| {
                let [s, t] = self.vector(source, format, count, scale(shifts[index]));
                self.texcoord(s, t)
            });
        }

        let view = self.transform_position(position_matrix, position);
        let normal_view = self.transform_normal(position_matrix, normal);
        let generated = self.texgens(key, position, normal, &texcoords, &texture_matrices);

        let [(color0_field, color0), (color1_field, color1)] = colors;
        let mut outputs = vec![
            (offset_of!(DrawVertex, position), position, VECTOR_LANES),
            (color0_field, color0, COLOR_LANES),
            (color1_field, color1, COLOR_LANES),
            (offset_of!(DrawVertex, normal), normal_view, VECTOR_LANES),
            (offset_of!(DrawVertex, pos_view), view, VECTOR_LANES),
        ];

        for (index, texcoord) in generated.into_iter().enumerate() {
            let field = offset_of!(DrawVertex, texcoords) + index * VECTOR_LANES * FLOAT_SIZE;
            outputs.push((field, texcoord, VECTOR_LANES));
        }

        self.store_vertex(&outputs);
    }
}

impl Frontend for VertexFrontend {
    type State = ParserState;
    type Location = u64;
    type Decoded = ParserKey;

    fn guest(&self) -> &Guest {
        &self.guest
    }

    fn decode(&self, _memory: &dyn GuestMem, _at: u64) -> Option<ParserKey> {
        Some(self.key.get())
    }

    fn next(&self, at: u64, _key: &ParserKey) -> Option<u64> {
        Some(at)
    }

    fn ends_block(&self, _key: &ParserKey) -> bool {
        true
    }

    fn begin_block(&mut self, builder: &mut FunctionBuilder, _at: u64) {
        let remaining = builder.get_state(self.slots.remaining);
        let zero = builder.iconst(Type::I32, 0);
        let done = builder.icmp(Condition::Eq, remaining, zero);
        builder.exit_if(done);
    }

    fn translate(&mut self, builder: &mut FunctionBuilder, key: &ParserKey, at: u64) {
        let data = builder.get_state(self.slots.data);
        let out = builder.get_state(self.slots.out);
        let xf = builder.get_state(self.slots.xf);
        let arrays = builder.get_state(self.slots.arrays);

        let mut decoder = Decoder {
            builder,
            data,
            offset: 0,
            out,
            xf,
            arrays,
        };
        decoder.vertex(key);

        let data = decoder.address(data, decoder.offset);
        let out = decoder.address(out, size_of::<DrawVertex>() as u64);
        builder.set_state(self.slots.data, data);
        builder.set_state(self.slots.out, out);

        let remaining = builder.get_state(self.slots.remaining);
        let one = builder.iconst(Type::I32, 1);
        let remaining = builder.isub(remaining, one);
        builder.set_state(self.slots.remaining, remaining);
        builder.jump(at);
    }

    fn finish_block(&mut self, builder: &mut FunctionBuilder, next: u64) {
        builder.jump(next);
    }

    fn write_location(&self, _state: &mut ParserState, _at: u64) {}
}
