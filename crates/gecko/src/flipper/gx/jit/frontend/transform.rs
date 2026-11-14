use jit_gir::{FloatCondition, Opcode, Type, Value};

use super::{Decoder, FLOAT_SIZE, selector};
use crate::flipper::gx::constants::*;
use crate::flipper::gx::jit::{ParserKey, TEXGEN_COUNT};
use crate::flipper::gx::regs::{
    DualTexGenReg, MatrixIndex0, MatrixIndex1, TexGenInputForm, TexGenProjection, TexGenReg, TexGenSrc,
};

const NORMAL_EPSILON: f32 = 1e-10;
const NORMAL_MATRIX_COUNT: u64 = 32;
const NORMAL_MATRIX_CELLS: usize = 3;
const POST_MATRIX_CELLS: usize = 4;
const MATRIX_COLUMNS: usize = 4;
const AFFINE_ROWS: usize = 3;
const TEXTURE_ROWS: usize = 2;
const PROJECTIVE_ROWS: usize = 3;

const LOW_HALVES: u8 = selector([0, 1, 0, 1]);
const HIGH_HALVES: u8 = selector([2, 3, 2, 3]);
const WITH_LAST_PAIR: u8 = selector([0, 1, 0, 2]);
const FIRST_PAIR: u8 = selector([0, 1, 0, 0]);
const INTERLEAVED: u8 = selector([0, 2, 0, 0]);

const TEXTURE_MATRIX_INDICES: [(usize, u32); TEXGEN_COUNT] = [
    (XF_MATRIX_INDEX_A, MatrixIndex0::TEX0_MTX_IDX_MASK),
    (XF_MATRIX_INDEX_A, MatrixIndex0::TEX1_MTX_IDX_MASK),
    (XF_MATRIX_INDEX_A, MatrixIndex0::TEX2_MTX_IDX_MASK),
    (XF_MATRIX_INDEX_A, MatrixIndex0::TEX3_MTX_IDX_MASK),
    (XF_MATRIX_INDEX_B, MatrixIndex1::TEX4_MTX_IDX_MASK),
    (XF_MATRIX_INDEX_B, MatrixIndex1::TEX5_MTX_IDX_MASK),
    (XF_MATRIX_INDEX_B, MatrixIndex1::TEX6_MTX_IDX_MASK),
    (XF_MATRIX_INDEX_B, MatrixIndex1::TEX7_MTX_IDX_MASK),
];

impl Decoder<'_> {
    fn xf_field(&mut self, cell: usize, mask: u32) -> Value {
        let value = self.load(Type::I32, 4, self.xf, (cell * FLOAT_SIZE) as u64);
        let mask_value = self.builder.iconst(Type::I32, mask as u64);
        let value = self.builder.band(value, mask_value);
        let shift = self.builder.iconst(Type::I32, mask.trailing_zeros() as u64);
        self.builder.lshr(value, shift)
    }

    pub(super) fn position_matrix(&mut self, streamed: bool) -> Value {
        if !streamed {
            return self.xf_field(XF_MATRIX_INDEX_A, MatrixIndex0::POS_MTX_IDX_MASK);
        }

        let index = self.stream_byte();
        let mask = self.builder.iconst(Type::I32, MatrixIndex0::POS_MTX_IDX_MASK as u64);
        self.builder.band(index, mask)
    }

    fn matrix(&mut self, base_cell: usize, index: Value, cells: usize) -> Value {
        let index = self.builder.zext(Type::I64, index);
        let size = self.builder.iconst(Type::I64, (cells * FLOAT_SIZE) as u64);
        let offset = self.builder.imul(index, size);
        let base = self.address(self.xf, (base_cell * FLOAT_SIZE) as u64);
        self.builder.iadd(base, offset)
    }

    fn transform(&mut self, matrix: Value, stride: usize, rows: usize, columns: usize, input: Value) -> Value {
        let mut products = [Value::NONE; AFFINE_ROWS];

        for row in 0..AFFINE_ROWS {
            products[row] = if row < rows {
                let values = self.load(Type::F32X4, 16, matrix, (row * stride * FLOAT_SIZE) as u64);
                self.builder.float_binary(Opcode::Fmul, values, input)
            } else {
                products[rows - 1]
            };
        }

        let [first, second, third] = products;
        let low = self.builder.shuffle(first, second, LOW_HALVES);
        let high = self.builder.shuffle(first, second, HIGH_HALVES);

        let terms: [Value; MATRIX_COLUMNS] = std::array::from_fn(|column| {
            let pair = if column < 2 { low } else { high };
            let lane = column as u8 % 2;
            let column = column as u8;
            self.builder
                .shuffle(pair, third, selector([lane, lane + 2, column, column]))
        });

        terms[1..columns].iter().fold(terms[0], |sum, &term| {
            self.builder.float_binary(Opcode::Fadd, sum, term)
        })
    }

    pub(super) fn transform_position(&mut self, index: Value, position: Value) -> Value {
        let matrix = self.matrix(0, index, XF_POS_MTX_STRIDE);
        self.transform(matrix, MATRIX_COLUMNS, AFFINE_ROWS, MATRIX_COLUMNS, position)
    }

    pub(super) fn transform_normal(&mut self, index: Value, normal: Value) -> Value {
        let mask = self.builder.iconst(Type::I32, NORMAL_MATRIX_COUNT - 1);
        let index = self.builder.band(index, mask);
        let matrix = self.matrix(XF_NRM_MTX_BASE, index, NORMAL_MATRIX_CELLS);
        let transformed = self.transform(matrix, NORMAL_MATRIX_CELLS, AFFINE_ROWS, NORMAL_MATRIX_CELLS, normal);

        let squared = self.builder.float_binary(Opcode::Fmul, transformed, transformed);
        let mut length = self.builder.extract_lane(squared, 0);

        for lane in 1..NORMAL_MATRIX_CELLS as u32 {
            let term = self.builder.extract_lane(squared, lane);
            length = self.builder.float_binary(Opcode::Fadd, length, term);
        }

        let length = self.builder.float_unary(Opcode::Fsqrt, Type::F32, length);
        let epsilon = self.constant(NORMAL_EPSILON);
        let degenerate = self.builder.fcmp(FloatCondition::Lt, length, epsilon);
        let divisor = self.splat(length);
        let normalized = self.builder.float_binary(Opcode::Fdiv, transformed, divisor);
        let zero = self.constant(0.0);
        let zero = self.splat(zero);
        self.builder.select(degenerate, zero, normalized)
    }

    fn near_zero(&mut self, value: Value) -> Value {
        let epsilon = self.constant(f32::EPSILON);
        let negative = self.constant(-f32::EPSILON);
        let below = self.builder.fcmp(FloatCondition::Lt, value, epsilon);
        let above = self.builder.fcmp(FloatCondition::Gt, value, negative);
        self.builder.band(below, above)
    }

    fn homogeneous(&mut self, coordinates: Value, q: Value) -> Value {
        let one = self.constant(1.0);
        let tail = self.builder.shuffle(q, one, selector([0, 0, 0, 0]));
        self.builder.shuffle(coordinates, tail, WITH_LAST_PAIR)
    }

    pub(super) fn texcoord(&mut self, s: Value, t: Value) -> Value {
        let one = self.constant(1.0);
        let ones = self.splat(one);
        let pairs = self.builder.shuffle(s, t, selector([0, 0, 0, 0]));
        self.builder.shuffle(pairs, ones, INTERLEAVED)
    }

    fn texgen(
        &mut self,
        key: &ParserKey,
        index: usize,
        position: Value,
        normal: Value,
        texcoords: &[Option<Value>; TEXGEN_COUNT],
        matrix_index: Value,
    ) -> Value {
        let texgen = TexGenReg::from_raw(key.texgens[index]);
        let zero = self.constant(0.0);
        let one = self.constant(1.0);
        let ones = self.splat(one);
        let basis = self.builder.shuffle(zero, one, selector([0, 0, 0, 0]));

        let source = match texgen.source_row() {
            TexGenSrc::Pos => position,
            TexGenSrc::Nrm => normal,
            TexGenSrc::Color | TexGenSrc::BinNrm | TexGenSrc::Tangent => basis,
            texcoord => texcoords[texcoord as usize - TexGenSrc::Tex0 as usize].unwrap_or(basis),
        };

        let input = match texgen.input_form() {
            TexGenInputForm::Ab11 => self.builder.shuffle(source, ones, FIRST_PAIR),
            TexGenInputForm::Abc1 => source,
        };

        let matrix = self.matrix(0, matrix_index, XF_POS_MTX_STRIDE);

        let (coordinates, q) = match texgen.projection() {
            TexGenProjection::St => {
                let coordinates = self.transform(matrix, MATRIX_COLUMNS, TEXTURE_ROWS, MATRIX_COLUMNS, input);
                (coordinates, one)
            }
            TexGenProjection::Stq => {
                let coordinates = self.transform(matrix, MATRIX_COLUMNS, PROJECTIVE_ROWS, MATRIX_COLUMNS, input);
                let q = self.builder.extract_lane(coordinates, 2);
                (coordinates, q)
            }
        };

        let coordinates = self.homogeneous(coordinates, q);

        let (coordinates, q) = if key.dual_texgen {
            let dual = DualTexGenReg::from_raw(key.dual_texgens[index]);

            let coordinates = if dual.normalize() {
                let epsilon = self.constant(f32::EPSILON);
                let negative = self.constant(-f32::EPSILON);
                let above = self.builder.fcmp(FloatCondition::Gt, q, epsilon);
                let below = self.builder.fcmp(FloatCondition::Lt, q, negative);
                let divisible = self.builder.bor(above, below);
                let reciprocal = self.builder.float_binary(Opcode::Fdiv, one, q);
                let reciprocal = self.builder.select(divisible, reciprocal, one);
                let scale = self.splat(reciprocal);
                let scaled = self.builder.float_binary(Opcode::Fmul, coordinates, scale);
                self.homogeneous(scaled, reciprocal)
            } else {
                coordinates
            };

            let cell = XF_POST_MTX_BASE + dual.post_mtx_idx() as usize * POST_MATRIX_CELLS;
            let matrix = self.address(self.xf, (cell * FLOAT_SIZE) as u64);
            let coordinates = self.transform(matrix, MATRIX_COLUMNS, AFFINE_ROWS, MATRIX_COLUMNS, coordinates);
            let q = self.builder.extract_lane(coordinates, 2);
            (coordinates, q)
        } else {
            (coordinates, q)
        };

        let near_zero = self.near_zero(q);
        let two = self.constant(2.0);
        let two = self.splat(two);
        let halves = self.builder.float_binary(Opcode::Fdiv, coordinates, two);
        let minimum = self.constant(-1.0);
        let minimum = self.splat(minimum);
        let clamped = self.builder.float_binary(Opcode::Fmax, minimum, halves);
        let clamped = self.builder.float_binary(Opcode::Fmin, ones, clamped);
        let zeros = self.splat(zero);
        let clamped = self.builder.shuffle(clamped, zeros, FIRST_PAIR);
        self.builder.select(near_zero, clamped, coordinates)
    }

    pub(super) fn texgens(
        &mut self,
        key: &ParserKey,
        position: Value,
        normal: Value,
        texcoords: &[Option<Value>; TEXGEN_COUNT],
        matrices: &[Option<Value>; TEXGEN_COUNT],
    ) -> [Value; TEXGEN_COUNT] {
        std::array::from_fn(|index| {
            if index >= key.texgen_count as usize {
                return texcoords[index].unwrap_or_else(|| {
                    let zero = self.constant(0.0);
                    self.texcoord(zero, zero)
                });
            }

            let matrix_index = match matrices[index] {
                Some(streamed) => streamed,
                None => {
                    let (cell, mask) = TEXTURE_MATRIX_INDICES[index];
                    self.xf_field(cell, mask)
                }
            };

            self.texgen(key, index, position, normal, texcoords, matrix_index)
        })
    }
}
