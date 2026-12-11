use crate::flipper::gx::draw::TextureFormat;

// GX compare function (shared by Z-mode and alpha compare)
#[chapa::bitenum]
#[derive(Debug, PartialEq, Hash, Eq)]
pub enum CompareFunc {
    Never = 0,
    Less = 1,
    Equal = 2,
    LessEqual = 3,
    Greater = 4,
    NotEqual = 5,
    GreaterEqual = 6,
    #[fallback]
    Always = 7,
}

// GX blend factor
#[chapa::bitenum]
#[derive(Debug, PartialEq, Hash, Eq)]
pub enum BlendFactor {
    Zero = 0,
    One = 1,
    SrcClr = 2,
    InvSrcClr = 3,
    SrcAlpha = 4,
    InvSrcAlpha = 5,
    DstAlpha = 6,
    #[fallback]
    InvDstAlpha = 7,
}

// GX alpha combine op
#[chapa::bitenum]
#[derive(Debug, PartialEq, Hash, Eq)]
pub enum AlphaOp {
    And = 0,
    Or = 1,
    Xor = 2,
    #[fallback]
    Xnor = 3,
}

// BP 0x40 Z-mode
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq, Default)]
pub struct ZMode {
    #[bits(0)]
    pub enable: bool,

    #[bits(1..=3)]
    pub func: CompareFunc,

    #[bits(4)]
    pub update_enable: bool,
}

#[chapa::bitenum]
#[derive(Debug, PartialEq, Eq, Hash)]
pub enum LogicOp {
    Clear = 0,
    And = 1,
    ReverseAnd = 2,
    Copy = 3,
    InvertedAnd = 4,
    Noop = 5,
    Xor = 6,
    Or = 7,
    Nor = 8,
    Equivalent = 9,
    Invert = 10,
    ReverseOr = 11,
    InvertedCopy = 12,
    InvertedOr = 13,
    Nand = 14,
    #[fallback]
    Set = 15,
}

// BP 0x41 Blend mode (PE_CMODE0)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq, Default)]
pub struct BlendMode {
    #[bits(0)]
    pub blend_enable: bool,

    #[bits(1)]
    pub logic_op_enable: bool,

    #[bits(2)]
    pub dither_enable: bool,

    #[bits(3)]
    pub color_update: bool,

    #[bits(4)]
    pub alpha_update: bool,

    #[bits(5..=7)]
    pub dst_factor: BlendFactor,

    #[bits(8..=10)]
    pub src_factor: BlendFactor,

    #[bits(11)]
    pub subtract: bool,

    #[bits(12..=15)] // TODO: double check
    pub logic_op: LogicOp,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DstAlpha {
    #[bits(0..=7)]
    pub alpha: u8,
    #[bits(8)]
    pub enable: bool,
}

#[chapa::bitenum]
#[derive(Debug, PartialEq, Hash, Eq)]
pub enum PixelFormat {
    Rgb8Z24 = 0,
    Rgba6Z24 = 1,
    Rgb565Z16 = 2,
    Z24 = 3,
    Y8 = 4,
    U8 = 5,
    V8 = 6,
    #[fallback]
    Yuv420 = 7,
}

impl PixelFormat {
    pub fn has_alpha(self) -> bool {
        matches!(self, PixelFormat::Rgba6Z24)
    }

    pub fn is_depth_only(self) -> bool {
        matches!(self, PixelFormat::Z24)
    }
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq, Default)]
pub struct PeControl {
    #[bits(0..=2)]
    pub pixel_format: PixelFormat,

    #[bits(3..=5)]
    pub depth_format: u8,

    #[bits(6)]
    pub early_ztest: bool,
}

// BP 0xF4 Z-texture bias
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TevZtex1 {
    #[bits(0..=23)]
    pub bias: u32,
}

// BP 0xF5 Z-texture control
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TevZtex2 {
    #[bits(0..=1)]
    pub tex_type: u8, // 0=u8, 1=u16, 2=u24
    #[bits(2..=3)]
    pub op: u8, // 0=disabled, 1=add, 2=replace
}

// BP 0xF3 Alpha compare
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct AlphaCompare {
    #[bits(0..=7)]
    pub ref0: u8,

    #[bits(8..=15)]
    pub ref1: u8,

    #[bits(16..=18)]
    pub comp0: CompareFunc,

    #[bits(19..=21)]
    pub comp1: CompareFunc,

    #[bits(22..=23)]
    pub op: AlphaOp,
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum TexCount {
    S, // 1D coordinate
    #[fallback]
    St, // 2D coordinate
}

impl TexCount {
    pub fn components(&self) -> usize {
        match self {
            TexCount::S => 1,
            TexCount::St => 2,
        }
    }
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum NrmCount {
    Xyz, // 3 components (normal only)
    #[fallback]
    Nbt, // 9 components (normal + binormal + tangent)
}

impl NrmCount {
    pub fn components(&self) -> usize {
        match self {
            NrmCount::Xyz => 3,
            NrmCount::Nbt => 9,
        }
    }
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum PosCount {
    Xy,
    #[fallback]
    Xyz,
}

impl PosCount {
    pub fn components(&self) -> usize {
        match self {
            PosCount::Xy => 2,
            PosCount::Xyz => 3,
        }
    }
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum ComponentFormat {
    U8,
    S8,
    U16,
    S16,
    #[fallback]
    F32,
}

impl ComponentFormat {
    pub fn size(&self) -> usize {
        match self {
            ComponentFormat::U8 | ComponentFormat::S8 => 1,
            ComponentFormat::U16 | ComponentFormat::S16 => 2,
            ComponentFormat::F32 => 4,
        }
    }
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum ColorCount {
    Rgb,
    #[fallback]
    Rgba,
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum ColorFormat {
    Rgb565,
    Rgb8,
    Rgbx8,
    Rgba4,
    Rgba6,
    #[fallback]
    Rgba8,
}

impl ColorFormat {
    pub fn data_size(&self) -> usize {
        match self {
            ColorFormat::Rgb565 | ColorFormat::Rgba4 => 2,
            ColorFormat::Rgb8 | ColorFormat::Rgba6 => 3,
            ColorFormat::Rgbx8 | ColorFormat::Rgba8 => 4,
        }
    }
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum AttributeType {
    None,
    Direct,
    Index8,
    #[fallback]
    Index16,
}

impl AttributeType {
    pub fn size(&self) -> usize {
        match self {
            AttributeType::None => 0,
            AttributeType::Index8 => 1,
            AttributeType::Index16 => 2,
            AttributeType::Direct => unimplemented!("illegal?"),
        }
    }
}

// CP 0x70-0x77 (one per vertex format)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy)]
pub struct VatA {
    #[bits(0)]
    pub pos_cnt: PosCount,

    #[bits(1..=3)]
    pub pos_fmt: ComponentFormat,

    #[bits(4..=8)]
    pub pos_shift: u8,

    #[bits(9)]
    pub nrm_cnt: NrmCount,

    #[bits(10..=12)]
    pub nrm_fmt: ComponentFormat,

    #[bits(13)]
    pub clr0_cnt: ColorCount,

    #[bits(14..=16)]
    pub clr0_fmt: ColorFormat,

    #[bits(17)]
    pub clr1_cnt: ColorCount,

    #[bits(18..=20)]
    pub clr1_fmt: ColorFormat,

    #[bits(21)]
    pub tex0_cnt: TexCount,

    #[bits(22..=24)]
    pub tex0_fmt: ComponentFormat,

    #[bits(25..=29)]
    pub tex0_shift: u8,

    #[bits(30)]
    pub byte_dequant: bool,

    #[bits(31)]
    pub nrm_index3: bool,
}

impl VatA {
    pub fn pos_data_size(&self) -> usize {
        self.pos_cnt().components() * self.pos_fmt().size()
    }

    pub fn nrm_data_size(&self) -> usize {
        self.nrm_cnt().components() * self.nrm_fmt().size()
    }

    /// Number of bytes the normal attribute occupies in the FIFO stream.
    pub fn nrm_stream_size(&self, attr: AttributeType) -> usize {
        match attr {
            AttributeType::None => 0,
            AttributeType::Direct => self.nrm_data_size(),
            AttributeType::Index8 => {
                if self.nrm_index3() && self.nrm_cnt() == NrmCount::Nbt {
                    3
                } else {
                    1
                }
            }
            AttributeType::Index16 => {
                if self.nrm_index3() && self.nrm_cnt() == NrmCount::Nbt {
                    6
                } else {
                    2
                }
            }
        }
    }

    pub fn clr0_data_size(&self) -> usize {
        self.clr0_fmt().data_size()
    }

    pub fn clr1_data_size(&self) -> usize {
        self.clr1_fmt().data_size()
    }

    pub fn tex0_data_size(&self) -> usize {
        self.tex0_cnt().components() * self.tex0_fmt().size()
    }
}

// CP 0x80-0x87 (one per vertex format)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy)]
pub struct VatB {
    #[bits(0)]
    pub tex1_cnt: TexCount,

    #[bits(1..=3)]
    pub tex1_fmt: ComponentFormat,

    #[bits(4..=8)]
    pub tex1_shift: u8,

    #[bits(9)]
    pub tex2_cnt: TexCount,

    #[bits(10..=12)]
    pub tex2_fmt: ComponentFormat,

    #[bits(13..=17)]
    pub tex2_shift: u8,

    #[bits(18)]
    pub tex3_cnt: TexCount,

    #[bits(19..=21)]
    pub tex3_fmt: ComponentFormat,

    #[bits(22..=26)]
    pub tex3_shift: u8,

    #[bits(27)]
    pub tex4_cnt: TexCount,

    #[bits(28..=30)]
    pub tex4_fmt: ComponentFormat,
}

impl VatB {
    pub fn tex1_data_size(&self) -> usize {
        self.tex1_cnt().components() * self.tex1_fmt().size()
    }

    pub fn tex2_data_size(&self) -> usize {
        self.tex2_cnt().components() * self.tex2_fmt().size()
    }

    pub fn tex3_data_size(&self) -> usize {
        self.tex3_cnt().components() * self.tex3_fmt().size()
    }

    pub fn tex4_data_size(&self) -> usize {
        self.tex4_cnt().components() * self.tex4_fmt().size()
    }
}

// CP 0x90-0x97 (one per vertex format)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy)]
pub struct VatC {
    #[bits(0..=4)]
    pub tex4_shift: u8,

    #[bits(5)]
    pub tex5_cnt: TexCount,

    #[bits(6..=8)]
    pub tex5_fmt: ComponentFormat,

    #[bits(9..=13)]
    pub tex5_shift: u8,

    #[bits(14)]
    pub tex6_cnt: TexCount,

    #[bits(15..=17)]
    pub tex6_fmt: ComponentFormat,

    #[bits(18..=22)]
    pub tex6_shift: u8,

    #[bits(23)]
    pub tex7_cnt: TexCount,

    #[bits(24..=26)]
    pub tex7_fmt: ComponentFormat,

    #[bits(27..=31)]
    pub tex7_shift: u8,
}

impl VatC {
    pub fn tex5_data_size(&self) -> usize {
        self.tex5_cnt().components() * self.tex5_fmt().size()
    }

    pub fn tex6_data_size(&self) -> usize {
        self.tex6_cnt().components() * self.tex6_fmt().size()
    }

    pub fn tex7_data_size(&self) -> usize {
        self.tex7_cnt().components() * self.tex7_fmt().size()
    }
}

// CP 0x60-0x67 (one per vertex format)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy)]
pub struct VcdHi {
    #[bits(0..=1)]
    pub tex0: AttributeType,

    #[bits(2..=3)]
    pub tex1: AttributeType,

    #[bits(4..=5)]
    pub tex2: AttributeType,

    #[bits(6..=7)]
    pub tex3: AttributeType,

    #[bits(8..=9)]
    pub tex4: AttributeType,

    #[bits(10..=11)]
    pub tex5: AttributeType,

    #[bits(12..=13)]
    pub tex6: AttributeType,

    #[bits(14..=15)]
    pub tex7: AttributeType,
}

// CP 0x50-0x57
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy)]
pub struct VcdLo {
    #[bits(0, alias = "pmidx")]
    pub pos_nrm_mtx_idx: bool,

    #[bits(1, alias = "t0midx")]
    pub tex0_mtx_idx: bool,

    #[bits(2, alias = "t1midx")]
    pub tex1_mtx_idx: bool,

    #[bits(3, alias = "t2midx")]
    pub tex2_mtx_idx: bool,

    #[bits(4, alias = "t3midx")]
    pub tex3_mtx_idx: bool,

    #[bits(5, alias = "t4midx")]
    pub tex4_mtx_idx: bool,

    #[bits(6, alias = "t5midx")]
    pub tex5_mtx_idx: bool,

    #[bits(7, alias = "t6midx")]
    pub tex6_mtx_idx: bool,

    #[bits(8, alias = "t7midx")]
    pub tex7_mtx_idx: bool,

    #[bits(9..=10, alias = "pos")]
    pub position: AttributeType,

    #[bits(11..=12, alias = "nrm")]
    pub normal: AttributeType,

    #[bits(13..=14, alias = "col0")]
    pub color0: AttributeType,

    #[bits(15..=16, alias = "col1")]
    pub color1: AttributeType,
}

impl VcdLo {
    /// Number of matrix index bytes in the vertex stream.
    pub fn mtx_idx_count(&self) -> usize {
        self.pos_nrm_mtx_idx() as usize
            + self.tex0_mtx_idx() as usize
            + self.tex1_mtx_idx() as usize
            + self.tex2_mtx_idx() as usize
            + self.tex3_mtx_idx() as usize
            + self.tex4_mtx_idx() as usize
            + self.tex5_mtx_idx() as usize
            + self.tex6_mtx_idx() as usize
            + self.tex7_mtx_idx() as usize
    }
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy)]
pub struct TxSetImage0 {
    #[bits(0..=9)]
    pub width: u16, // width - 1

    #[bits(10..=19)]
    pub height: u16, // height - 1

    #[bits(20..=23)]
    pub format: TextureFormat,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy)]
pub struct TxSetImage1 {
    #[bits(0..=14)]
    pub tmem_even: u16,
    #[bits(15..=17)]
    pub cache_width: u8,
    #[bits(18..=20)]
    pub cache_height: u8,
    #[bits(21)]
    pub manually_managed: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy)]
pub struct TxSetImage2 {
    #[bits(0..=14)]
    pub tmem_odd: u16,
    #[bits(15..=17)]
    pub cache_width: u8,
    #[bits(18..=20)]
    pub cache_height: u8,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy)]
pub struct PreloadMode {
    #[bits(0..=14)]
    pub count: u16,
    #[bits(15..=16)]
    pub tile_type: u8,
}

impl PreloadMode {
    pub fn split_banks(&self) -> bool {
        self.tile_type() == 3
    }
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy)]
pub struct PreloadAddress {
    #[bits(0..=23)]
    pub address: u32,
}

impl PreloadAddress {
    pub fn byte_address(&self) -> usize {
        self.address() as usize * super::constants::TMEM_LINE_SIZE
    }
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy)]
pub struct LoadTlut1 {
    #[bits(0..=9)]
    pub tmem_offset: u16,
    #[bits(10..=20)]
    pub count: u16,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy)]
pub struct TxSetImage3 {
    #[bits(0..=23)]
    pub image_base: u32,
}

impl TxSetImage3 {
    /// Physical RAM address (image_base << 5)
    pub fn ram_addr(&self) -> usize {
        self.image_base() as usize * 32
    }
}

#[chapa::bitenum]
#[derive(Debug, PartialEq, Eq, Hash)]
pub enum WrapMode {
    Clamp = 0,
    Repeat = 1,
    #[fallback]
    Mirror = 2,
}

#[chapa::bitenum]
#[derive(Debug, PartialEq, Eq, Hash)]
pub enum MagFilter {
    Nearest = 0,
    #[fallback]
    Linear = 1,
}

#[chapa::bitenum]
#[derive(Debug, PartialEq, Eq, Hash)]
pub enum MinFilter {
    Nearest = 0,
    NearestMipmapNearest = 1,
    NearestMipmapLinear = 2,
    Linear = 4,
    LinearMipmapNearest = 5,
    #[fallback]
    LinearMipmapLinear = 6,
}

impl MinFilter {
    pub fn uses_mipmaps(self) -> bool {
        !matches!(self, Self::Nearest | Self::Linear)
    }
}

#[chapa::bitenum]
#[derive(Debug, PartialEq, Eq, Hash)]
pub enum RasterChannel {
    Color0 = 0,
    Color1 = 1,
    Alpha0 = 2,
    Alpha1 = 3,
    Color0A0 = 4,
    Color1A1 = 5,
    ColorZero = 6,
    #[fallback]
    Bump = 7,
}

// BP 0x28-0x2F RAS1_TREF0-7
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TevOrder {
    #[bits(0..=2)]
    pub texmap0: u8,

    #[bits(3..=5)]
    pub texcoord0: u8,

    #[bits(6)]
    pub tex_enable0: bool,

    #[bits(7..=9)]
    pub channel0: RasterChannel,

    #[bits(12..=14)]
    pub texmap1: u8,

    #[bits(15..=17)]
    pub texcoord1: u8,

    #[bits(18)]
    pub tex_enable1: bool,

    #[bits(19..=21)]
    pub channel1: RasterChannel,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TevStageOrder {
    #[bits(0..=2)]
    pub texmap: u8,

    #[bits(3..=5)]
    pub texcoord: u8,

    #[bits(6)]
    pub tex_enable: bool,

    #[bits(7..=9)]
    pub channel: RasterChannel,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy)]
pub struct TxSetMode0 {
    #[bits(0..=1)]
    pub wrap_s: WrapMode,

    #[bits(2..=3)]
    pub wrap_t: WrapMode,

    #[bits(4..=4)]
    pub mag_filter: MagFilter,

    #[bits(5..=7)]
    pub min_filter: MinFilter,

    #[bits(9..=16)]
    pub lod_bias: u8,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TxSetMode1 {
    #[bits(0..=7)]
    pub min_lod: u8,
    #[bits(8..=15)]
    pub max_lod: u8,
}

// TEV color combiner input select (SELA-SELD)
#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum TevColorIn {
    PrevColor = 0x0,
    PrevAlpha = 0x1,
    Reg0Color = 0x2,
    Reg0Alpha = 0x3,
    Reg1Color = 0x4,
    Reg1Alpha = 0x5,
    Reg2Color = 0x6,
    Reg2Alpha = 0x7,
    TexColor = 0x8,
    TexAlpha = 0x9,
    RasColor = 0xA,
    RasAlpha = 0xB,
    One = 0xC,
    Half = 0xD,
    Konst = 0xE,
    #[fallback]
    Zero = 0xF,
}

impl std::fmt::Display for TevColorIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::PrevColor => "Previous Color",
            Self::PrevAlpha => "Previous Alpha",
            Self::Reg0Color => "Reg0 Color",
            Self::Reg0Alpha => "Reg0 Alpha",
            Self::Reg1Color => "Reg1 Color",
            Self::Reg1Alpha => "Reg1 Alpha",
            Self::Reg2Color => "Reg2 Color",
            Self::Reg2Alpha => "Reg2 Alpha",
            Self::TexColor => "Texture Color",
            Self::TexAlpha => "Texture Alpha",
            Self::RasColor => "Vertex Color",
            Self::RasAlpha => "Vertex Alpha",
            Self::One => "1",
            Self::Half => "0.5",
            Self::Konst => "Constant",
            Self::Zero => "0",
        })
    }
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum TevBias {
    Zero = 0,
    AddHalf = 1,
    SubHalf = 2,
    #[fallback]
    Compare = 3,
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum TevScale {
    Scale1 = 0,
    Scale2 = 1,
    Scale4 = 2,
    #[fallback]
    Divide2 = 3,
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum TevRegId {
    TevPrev = 0,
    TevReg0 = 1,
    TevReg1 = 2,
    #[fallback]
    TevReg2 = 3,
}

impl std::fmt::Display for TevRegId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::TevPrev => "Previous",
            Self::TevReg0 => "Reg0",
            Self::TevReg1 => "Reg1",
            Self::TevReg2 => "Reg2",
        })
    }
}

// BP 0xC0+stage*2 TEV

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TevColorEnv {
    #[bits(0..=3)]
    pub d: TevColorIn,

    #[bits(4..=7)]
    pub c: TevColorIn,

    #[bits(8..=11)]
    pub b: TevColorIn,

    #[bits(12..=15)]
    pub a: TevColorIn,

    #[bits(16..=17)]
    pub bias: TevBias,

    #[bits(18)]
    pub sub: bool,

    #[bits(19)]
    pub clamp: bool,

    #[bits(20..=21)]
    pub scale: TevScale,

    #[bits(22..=23)]
    pub dest: TevRegId,
}

// TEV alpha combiner input select (SELA-SELD)
#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum TevAlphaIn {
    PrevAlpha = 0,
    Reg0Alpha = 1,
    Reg1Alpha = 2,
    Reg2Alpha = 3,
    TexAlpha = 4,
    RasAlpha = 5,
    Konst = 6,
    #[fallback]
    Zero = 7,
}

impl std::fmt::Display for TevAlphaIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::PrevAlpha => "Previous Alpha",
            Self::Reg0Alpha => "Reg0 Alpha",
            Self::Reg1Alpha => "Reg1 Alpha",
            Self::Reg2Alpha => "Reg2 Alpha",
            Self::TexAlpha => "Texture Alpha",
            Self::RasAlpha => "Vertex Alpha",
            Self::Konst => "Constant",
            Self::Zero => "0",
        })
    }
}

// BP 0xC1+stage*2 TEV
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TevAlphaEnv {
    #[bits(4..=6)]
    pub d: TevAlphaIn,

    #[bits(7..=9)]
    pub c: TevAlphaIn,

    #[bits(10..=12)]
    pub b: TevAlphaIn,

    #[bits(13..=15)]
    pub a: TevAlphaIn,

    #[bits(16..=17)]
    pub bias: TevBias,

    #[bits(18)]
    pub sub: bool,

    #[bits(19)]
    pub clamp: bool,

    #[bits(20..=21)]
    pub scale: TevScale,

    #[bits(22..=23)]
    pub dest: TevRegId,
}

// TEV color register type
#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum TevRegType {
    Color = 0,
    #[fallback]
    Constant = 1,
}

// BP 0xE0/0xE2/0xE4/0xE6 TEV_REGISTERL
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TevRegisterL {
    #[bits(0..=10)]
    pub r: u16,

    #[bits(12..=22)]
    pub a: u16,

    #[bits(23)]
    pub reg_type: TevRegType,
}

// BP 0xE1/0xE3/0xE5/0xE7 TEV_REGISTERH
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TevRegisterH {
    #[bits(0..=10)]
    pub b: u16,

    #[bits(12..=22)]
    pub g: u16,

    #[bits(23)]
    pub reg_type: TevRegType,
}

// BP 0x00 GEN_MODE
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct GenMode {
    #[bits(10..=13)]
    pub num_tev_stages: u8, // num stages - 1
    #[bits(14..=15)]
    pub cull_mode: CullMode,
    #[bits(16..=18)]
    pub num_ind_stages: u8,
    #[bits(19)]
    pub z_freeze: bool,
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum IndTexFormat {
    Itf8 = 0,
    Itf5 = 1,
    Itf4 = 2,
    #[fallback]
    Itf3 = 3,
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum IndTexBumpAlpha {
    Off = 0,
    S = 1,
    T = 2,
    #[fallback]
    U = 3,
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum IndMtxIndex {
    Off = 0,
    Mtx0 = 1,
    Mtx1 = 2,
    #[fallback]
    Mtx2 = 3,
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum IndMtxId {
    Indirect = 0,
    S = 1,
    T = 2,
    #[fallback]
    Invalid = 3, // libogc?
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum IndTexWrap {
    Off = 0,
    W256 = 1,
    W128 = 2,
    W64 = 3,
    W32 = 4,
    W16 = 5,
    W0 = 6,
    #[fallback]
    W0Alt = 7,
}

// BP 0x10+N indirect TEV command, one per TEV stage.
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TevIndirect {
    #[bits(0..=1)]
    pub bt: u8, // which indirect stage supplies the coord
    #[bits(2..=3)]
    pub fmt: IndTexFormat,
    #[bits(4)]
    pub bias_s: bool,
    #[bits(5)]
    pub bias_t: bool,
    #[bits(6)]
    pub bias_u: bool,
    #[bits(7..=8)]
    pub bs: IndTexBumpAlpha,
    #[bits(9..=10)]
    pub matrix_index: IndMtxIndex,
    #[bits(11..=12)]
    pub matrix_id: IndMtxId,
    #[bits(13..=15)]
    pub sw: IndTexWrap,
    #[bits(16..=18)]
    pub tw: IndTexWrap,
    #[bits(19)]
    pub lb_utclod: bool,
    #[bits(20)]
    pub fb_addprev: bool,
}

// BP 0x25/0x26 RAS1_SS0/SS1
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Ras1Ss {
    #[bits(0..=3)]
    pub ss0: u8,
    #[bits(4..=7)]
    pub ts0: u8,
    #[bits(8..=11)]
    pub ss1: u8,
    #[bits(12..=15)]
    pub ts1: u8,
}

// BP 0x27 RAS1_IREF
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Ras1IRef {
    #[bits(0..=2)]
    pub bi0: u8,
    #[bits(3..=5)]
    pub bc0: u8,
    #[bits(6..=8)]
    pub bi1: u8,
    #[bits(9..=11)]
    pub bc1: u8,
    #[bits(12..=14)]
    pub bi2: u8,
    #[bits(15..=17)]
    pub bc2: u8,
    #[bits(18..=20)]
    pub bi3: u8,
    #[bits(21..=23)]
    pub bc3: u8,
}

// BP 0x06..=0x0E IND_MTX_{A,B,C}{0,1,2}. Three 32-bit rows together
// describe one 2x3 indirect matrix plus a 5-bit shared scale exponent.
// Elements are 11-bit signed. The combined scale is formed by
// (A[22:24] << 0) | (B[22:24] << 2) | (C[22:23] << 4) per libogc.
#[derive(Debug, Clone, Copy, Default)]
pub struct IndMtx {
    pub a: u32,
    pub b: u32,
    pub c: u32,
}

fn sign_extend_11(val: u32) -> i32 {
    let v = (val & 0x7FF) as i32;
    if v & 0x400 != 0 { v - 0x800 } else { v }
}

impl IndMtx {
    pub fn row0(&self) -> [i32; 3] {
        [sign_extend_11(self.a), sign_extend_11(self.b), sign_extend_11(self.c)]
    }

    pub fn row1(&self) -> [i32; 3] {
        [
            sign_extend_11(self.a >> 11),
            sign_extend_11(self.b >> 11),
            sign_extend_11(self.c >> 11),
        ]
    }

    pub fn scale(&self) -> u8 {
        let s0 = ((self.a >> 22) & 0x3) as u8;
        let s1 = ((self.b >> 22) & 0x3) as u8;
        let s2 = ((self.c >> 22) & 0x1) as u8;
        s0 | (s1 << 2) | (s2 << 4)
    }

    pub fn scale_exponent(&self) -> i32 {
        17 - self.scale() as i32
    }
}

#[chapa::bitenum]
#[derive(Debug, PartialEq, Eq, Hash)]
pub enum CullMode {
    None = 0,
    Back = 1,
    Front = 2,
    #[fallback]
    All = 3,
}

// XF 0x1018 Matrix Index A (position/tex0-3 matrix indices)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct MatrixIndex0 {
    #[bits(0..=5)]
    pub pos_mtx_idx: u8,

    #[bits(6..=11)]
    pub tex0_mtx_idx: u8,

    #[bits(12..=17)]
    pub tex1_mtx_idx: u8,

    #[bits(18..=23)]
    pub tex2_mtx_idx: u8,

    #[bits(24..=29)]
    pub tex3_mtx_idx: u8,
}

impl MatrixIndex0 {
    pub fn tex_mtx_idx(&self, n: usize) -> u8 {
        match n {
            0 => self.tex0_mtx_idx(),
            1 => self.tex1_mtx_idx(),
            2 => self.tex2_mtx_idx(),
            3 => self.tex3_mtx_idx(),
            _ => 0,
        }
    }
}

// XF 0x1019 Matrix Index B (tex4-7 matrix indices)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct MatrixIndex1 {
    #[bits(0..=5)]
    pub tex4_mtx_idx: u8,

    #[bits(6..=11)]
    pub tex5_mtx_idx: u8,

    #[bits(12..=17)]
    pub tex6_mtx_idx: u8,

    #[bits(18..=23)]
    pub tex7_mtx_idx: u8,
}

impl MatrixIndex1 {
    pub fn tex_mtx_idx(&self, n: usize) -> u8 {
        match n {
            4 => self.tex4_mtx_idx(),
            5 => self.tex5_mtx_idx(),
            6 => self.tex6_mtx_idx(),
            7 => self.tex7_mtx_idx(),
            _ => 0,
        }
    }
}

// Diffuse lighting function
#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum DiffuseFn {
    None = 0,
    Signed = 1,
    #[fallback]
    Clamp = 2,
}

// Attenuation function
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum AttnFn {
    None,
    Spot,
    Spec,
}

// XF 0x100E-0x1011 Channel Control
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct ChanCtrl {
    #[bits(0)]
    pub mat_src: bool,

    #[bits(1)]
    pub enable: bool,

    #[bits(2..=5)]
    pub lit_mask_lo: u8,

    #[bits(6)]
    pub amb_src: bool,

    #[bits(7..=8)]
    pub diff_fn: DiffuseFn,

    #[bits(9)]
    pub attn_enable: bool,

    #[bits(10)]
    pub attn_select: bool,

    #[bits(11..=14)]
    pub lit_mask_hi: u8,
}

impl ChanCtrl {
    pub fn light_mask(&self) -> u8 {
        self.lit_mask_lo() | (self.lit_mask_hi() << 4)
    }

    pub fn attn_fn(&self) -> AttnFn {
        if !self.attn_enable() {
            AttnFn::None
        } else if self.attn_select() {
            AttnFn::Spot
        } else {
            AttnFn::Spec
        }
    }
}

// XF 0x1040-0x1047: Texture coordinate generation parameters
#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum TexGenProjection {
    St, // 2x4 matrix (s, t output)
    #[fallback]
    Stq, // 3x4 matrix (s, t, q output)
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum TexGenInputForm {
    Ab11, // (a, b, 1.0, 1.0)
    #[fallback]
    Abc1, // (a, b, c, 1.0)
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum TexGenType {
    Regular = 0,
    EmbossMap = 1,
    Color0 = 2,
    #[fallback]
    Color1 = 3,
}

#[chapa::bitenum]
#[derive(Debug, PartialEq)]
pub enum TexGenSrc {
    Pos = 0,
    Nrm = 1,
    Color = 2,
    BinNrm = 3,
    Tangent = 4,
    Tex0 = 5,
    Tex1 = 6,
    Tex2 = 7,
    Tex3 = 8,
    Tex4 = 9,
    Tex5 = 10,
    Tex6 = 11,
    #[fallback]
    Tex7 = 12,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy)]
pub struct TexGenReg {
    #[bits(1)]
    pub projection: TexGenProjection,

    #[bits(2, alias = "input_form")]
    pub texgen_input_form: TexGenInputForm,

    #[bits(4..=6)]
    pub texgen_type: TexGenType,

    #[bits(7..=11)]
    pub source_row: TexGenSrc,

    #[bits(12..=14)]
    pub emboss_source: u8,

    #[bits(15..=17)]
    pub emboss_light: u8,
}

// XF 0x1050-0x1057: Dual texture transform (post-transform)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy)]
pub struct DualTexGenReg {
    #[bits(0..=5)]
    pub post_mtx_idx: u8,

    #[bits(6)]
    pub normalize: bool,
}

// BP 0x49 BPMEM_EFB_TL (EFB copy source top-left)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct EfbCopySrc {
    #[bits(0..=9)]
    pub left: u16,

    #[bits(10..=19)]
    pub top: u16,
}

// BP 0x4A BPMEM_EFB_WH (EFB copy source dimensions, stored as size-1)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct EfbCopyDims {
    #[bits(0..=9)]
    pub width_minus1: u16,

    #[bits(10..=19)]
    pub height_minus1: u16,
}

// BP 0x4B BPMEM_EFB_ADDR (EFB copy destination base address)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct EfbCopyDst {
    #[bits(0..=23)]
    pub addr_base: u32,
}

impl EfbCopyDst {
    /// Physical RAM address (addr_base << 5).
    pub fn addr(&self) -> u32 {
        self.addr_base() << 5
    }
}

// BP 0x4D BPMEM_EFB_STRIDE (EFB copy destination stride)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct EfbCopyDstStride {
    #[bits(0..=9)]
    pub stride: u16,
}

impl EfbCopyDstStride {
    pub fn stride_bytes(&self) -> u32 {
        (self.stride() as u32) << 5
    }
}

// BP 0x4E BPMEM_COPYYSCALE (display copy vertical scale)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DispCopyYScale {
    #[bits(0..=8)]
    pub scale: u16,
}

// BP 0x52 BPMEM_TRIGGER_EFB_COPY (PE copy execute/trigger)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct PeCopyCmd {
    #[bits(0)]
    pub clamp_top: bool,
    #[bits(1)]
    pub clamp_bottom: bool,

    // Texture copy format: bit 3 is the high nibble-bit, bits 4-6 are the low
    // three bits.
    #[bits(3)]
    pub fmt_hi: bool,

    #[bits(4..=6)]
    pub fmt_lo: u8,

    #[bits(7..=8)]
    pub gamma: u8,

    #[bits(9)]
    pub half: bool,

    #[bits(10)]
    pub scale_invert: bool,

    #[bits(11)]
    pub clear: bool,

    #[bits(12..=13)]
    pub frame_to_field: u8,

    #[bits(14)]
    pub copy_to_xfb: bool,

    #[bits(15)]
    pub intensity_fmt: bool,

    #[bits(16)]
    pub auto_conv: bool,
}

impl PeCopyCmd {
    /// 4-bit GX texture copy destination format (only valid when
    /// `copy_to_xfb == false`).
    pub fn copy_format(&self) -> u8 {
        ((self.fmt_hi() as u8) << 3) | self.fmt_lo()
    }
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CopyFilter0 {
    #[bits(0..=5)]
    pub weight0: u32,
    #[bits(6..=11)]
    pub weight1: u32,
    #[bits(12..=17)]
    pub weight2: u32,
    #[bits(18..=23)]
    pub weight3: u32,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CopyFilter1 {
    #[bits(0..=5)]
    pub weight4: u32,
    #[bits(6..=11)]
    pub weight5: u32,
    #[bits(12..=17)]
    pub weight6: u32,
}

// BP 0x4F BPMEM_CLEAR_AR (PE clear alpha/red)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct PeClearAr {
    #[bits(0..=7)]
    pub red: u8,

    #[bits(8..=15)]
    pub alpha: u8,
}

// BP 0x50 BPMEM_CLEAR_GB (PE clear green/blue)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct PeClearGb {
    #[bits(0..=7)]
    pub blue: u8,

    #[bits(8..=15)]
    pub green: u8,
}

// BP 0x51 BPMEM_CLEAR_Z (PE clear depth)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct PeClearZ {
    #[bits(0..=23)]
    pub z: u32,
}

// BP 0x20/0x21 SU_SCIS_TL / SU_SCIS_BR (scissor rect corner)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct SuScisRect {
    #[bits(0..=10)]
    pub y: u16,

    #[bits(12..=22)]
    pub x: u16,
}

// BP 0x59 SU_SCIS_OFFSET (scissor offset, encoded as (val + 342) / 2)
#[chapa::bitfield(u32, order = lsb0)]
#[derive(Debug, Clone, Copy, Default)]
pub struct SuScisOffset {
    #[bits(0..=9)]
    pub x: u16,

    #[bits(10..=19)]
    pub y: u16,
}
