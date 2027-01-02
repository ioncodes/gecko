pub mod regs;

use crate::scheduler;
use crate::system::{System, SystemId};

const CLOCK_FREQUENCIES: [u64; 2] = [27_000_000, 54_000_000];

#[derive(Clone, Copy)]
pub struct VideoInterface {
    pub vtr: regs::VerticalTiming,
    pub htr0: regs::HorizontalTiming0,
    pub htr1: regs::HorizontalTiming1,
    pub vto: regs::VerticalTimingOdd,
    pub vte: regs::VerticalTimingEven,
    pub dcr: regs::DisplayConfiguration,
    pub bbei: regs::BurstBlankingEvenInterval,
    pub bboi: regs::BurstBlankingOddInterval,
    pub tfbl: regs::TopFieldBase,
    pub tfbr: regs::TopFieldBaseRight,
    pub bfbl: regs::BottomFieldBase,
    pub bfbr: regs::BottomFieldBaseRight,
    pub dpv: regs::DisplayPositionVertical,
    pub dph: regs::DisplayPositionHorizontal,
    pub di0: regs::DisplayInterrupt0,
    pub di1: regs::DisplayInterrupt1,
    pub di2: regs::DisplayInterrupt2,
    pub di3: regs::DisplayInterrupt3,
    pub dl0: regs::DisplayLatch0,
    pub dl1: regs::DisplayLatch1,
    pub hsw: regs::HorizontalScalingWidth,
    pub hsr: regs::HorizontalScalingRegister,
    pub fct0: regs::FilterCoefficient0,
    pub fct1: regs::FilterCoefficient1,
    pub fct2: regs::FilterCoefficient2,
    pub fct3: regs::FilterCoefficient3,
    pub fct4: regs::FilterCoefficient4,
    pub fct5: regs::FilterCoefficient5,
    pub fct6: regs::FilterCoefficient6,
    pub viclk: regs::ViClockSelect,
    pub visel: regs::ViDtvStatus,
    pub unknown_70: regs::ViUnknown70,
    pub border_hbe: regs::BorderHbe,
    pub border_hbs: regs::BorderHbs,

    // VI timing state
    pub half_line_count: u32,
    pub ticks_last_line_start: u64,
    pub half_line_scheduled: bool,

    pub latched_xfb_base: u32,
    pub latched_even_field: bool,
}

impl VideoInterface {
    pub fn new() -> Self {
        VideoInterface {
            vtr: regs::VerticalTiming::from_raw(0),
            htr0: regs::HorizontalTiming0::from_raw(0),
            htr1: regs::HorizontalTiming1::from_raw(0),
            vto: regs::VerticalTimingOdd::from_raw(0),
            vte: regs::VerticalTimingEven::from_raw(0),
            dcr: regs::DisplayConfiguration::from_raw(0),
            bbei: regs::BurstBlankingEvenInterval::from_raw(0),
            bboi: regs::BurstBlankingOddInterval::from_raw(0),
            tfbl: regs::TopFieldBase::from_raw(0),
            tfbr: regs::TopFieldBaseRight::from_raw(0),
            bfbl: regs::BottomFieldBase::from_raw(0),
            bfbr: regs::BottomFieldBaseRight::from_raw(0),
            dpv: regs::DisplayPositionVertical::from_raw(0),
            dph: regs::DisplayPositionHorizontal::from_raw(0),
            di0: regs::DisplayInterrupt0::from_raw(0),
            di1: regs::DisplayInterrupt1::from_raw(0),
            di2: regs::DisplayInterrupt2::from_raw(0),
            di3: regs::DisplayInterrupt3::from_raw(0),
            dl0: regs::DisplayLatch0::from_raw(0),
            dl1: regs::DisplayLatch1::from_raw(0),
            hsw: regs::HorizontalScalingWidth::from_raw(0),
            hsr: regs::HorizontalScalingRegister::from_raw(0),
            fct0: regs::FilterCoefficient0::from_raw(0),
            fct1: regs::FilterCoefficient1::from_raw(0),
            fct2: regs::FilterCoefficient2::from_raw(0),
            fct3: regs::FilterCoefficient3::from_raw(0),
            fct4: regs::FilterCoefficient4::from_raw(0),
            fct5: regs::FilterCoefficient5::from_raw(0),
            fct6: regs::FilterCoefficient6::from_raw(0),
            viclk: regs::ViClockSelect::from_raw(0),
            visel: regs::ViDtvStatus::from_raw(0),
            unknown_70: regs::ViUnknown70::from_raw(0),
            border_hbe: regs::BorderHbe::from_raw(0),
            border_hbs: regs::BorderHbs::from_raw(0),
            half_line_count: 0,
            ticks_last_line_start: 0,
            half_line_scheduled: false,
            latched_xfb_base: 0,
            latched_even_field: false,
        }
    }

    pub fn preset_ipl_display(&mut self, format: regs::VideoFormat) {
        self.vtr = self.vtr.with_equalization_pulse(6).with_active_video(0);
        self.htr0 = self
            .htr0
            .with_halfline_width(429)
            .with_horizontal_sync_end(105)
            .with_horizontal_sync_start(71);
        self.htr1 = self
            .htr1
            .with_horizontal_sync_width(64)
            .with_horizontal_blank_end(162)
            .with_horizontal_blank_start(373);
        self.vto = self
            .vto
            .with_pre_blanking_in_half_lines(502)
            .with_post_blanking_in_half_lines(5);
        self.vte = self
            .vte
            .with_pre_blanking_in_half_lines(503)
            .with_post_blanking_in_half_lines(4);
        self.di0 = self
            .di0
            .with_horizontal_count(430)
            .with_vertical_count(263)
            .with_enable(true);
        self.di1 = self
            .di1
            .with_horizontal_count(1)
            .with_vertical_count(1)
            .with_enable(true);
        self.dcr = self.dcr.with_video_format(format).with_enable(true);
    }

    pub fn ticks_per_sample(&self, system: SystemId) -> u64 {
        let clock_idx = self.viclk.clock_select() as usize & 1;
        2 * scheduler::cpu_clock(system) / CLOCK_FREQUENCIES[clock_idx]
    }

    pub fn ticks_per_half_line(&self, system: SystemId) -> u64 {
        self.ticks_per_sample(system) * self.htr0.halfline_width() as u64
    }

    fn half_lines_per_even_field(&self) -> u32 {
        let equ = self.vtr.equalization_pulse() as u32;
        let acv = self.vtr.active_video() as u32;
        let pre_blank = self.vte.pre_blanking_in_half_lines() as u32;
        let post_blank = self.vte.post_blanking_in_half_lines() as u32;
        3 * equ + pre_blank + 2 * acv + post_blank
    }

    fn half_lines_per_odd_field(&self) -> u32 {
        let equ = self.vtr.equalization_pulse() as u32;
        let acv = self.vtr.active_video() as u32;
        let pre_blank = self.vto.pre_blanking_in_half_lines() as u32;
        let post_blank = self.vto.post_blanking_in_half_lines() as u32;
        3 * equ + pre_blank + 2 * acv + post_blank
    }

    fn total_half_lines(&self) -> u32 {
        self.half_lines_per_even_field() + self.half_lines_per_odd_field()
    }

    fn odd_field_active_half_lines(&self) -> (u32, u32) {
        let equ = self.vtr.equalization_pulse() as u32;
        let acv = self.vtr.active_video() as u32;
        let start = 3 * equ + self.vto.pre_blanking_in_half_lines() as u32;
        (start, start + 2 * acv)
    }

    fn even_field_active_half_lines(&self) -> (u32, u32) {
        let equ = self.vtr.equalization_pulse() as u32;
        let acv = self.vtr.active_video() as u32;
        let start = self.half_lines_per_odd_field() + 3 * equ + self.vte.pre_blanking_in_half_lines() as u32;
        (start, start + 2 * acv)
    }

    /// Returns true if any DI register has both IR_INT and IR_MASK set.
    #[inline(always)]
    pub fn vi_interrupt_active(&self) -> bool {
        (self.di0.interrupt() && self.di0.enable())
            || (self.di1.interrupt() && self.di1.enable())
            || (self.di2.interrupt() && self.di2.enable())
            || (self.di3.interrupt() && self.di3.enable())
    }

    /// Compute the current DPH value from the cycle count.
    pub fn dph_value(&self, system: SystemId, cycles: u64) -> u16 {
        let hl_width = self.htr0.halfline_width() as u64;
        let ticks_per_hl = self.ticks_per_half_line(system);
        if ticks_per_hl == 0 || hl_width == 0 {
            return 1;
        }

        let elapsed = cycles.saturating_sub(self.ticks_last_line_start);
        let raw = 1 + hl_width * elapsed / ticks_per_hl;
        raw.clamp(1, hl_width * 2) as u16
    }

    /// Called once per half-line from the scheduler event.
    /// Advances the half-line counter, updates DPV, and checks DI interrupts.
    pub fn on_half_line(&mut self, cycles: u64) {
        let total_hl = self.total_half_lines();
        if total_hl == 0 {
            return;
        }

        self.half_line_count += 1;
        if self.half_line_count >= total_hl {
            self.half_line_count = 0;
        }

        if (self.half_line_count & 1) == 0 {
            self.ticks_last_line_start = cycles;
        }

        self.dpv.set_vertical_count((1 + self.half_line_count / 2) as u16);

        let hl_width = self.htr0.halfline_width() as u32;
        let current_vct = 1 + self.half_line_count / 2;
        let current_parity = self.half_line_count & 1;

        macro_rules! check_di {
            ($di:expr) => {
                if $di.enable() {
                    let target_parity = if $di.horizontal_count() as u32 > hl_width {
                        1
                    } else {
                        0
                    };
                    if current_vct == $di.vertical_count() as u32 && current_parity == target_parity {
                        $di.set_interrupt(true);
                    }
                }
            };
        }

        check_di!(self.di0);
        check_di!(self.di1);
        check_di!(self.di2);
        check_di!(self.di3);
    }

    #[inline(always)]
    pub fn in_even_field(&self) -> bool {
        self.half_line_count >= self.half_lines_per_odd_field()
    }

    pub fn frame_dimensions(&self) -> (u32, u32) {
        let hsw_raw = self.hsw.raw();
        let width = (((hsw_raw >> 8) & 0x7F) * 16) as u32;
        let active_lines = self.vtr.active_video() as u32;
        let interlaced = self.dcr.interlaced();
        let height = if active_lines == 0 {
            480
        } else if interlaced {
            active_lines.saturating_mul(2)
        } else {
            active_lines
        };
        (if width == 0 { 640 } else { width }, height)
    }

    pub fn latched_field_base(&self, stride: u32) -> u32 {
        let odd_pre_blanking = self.vto.pre_blanking_in_half_lines();
        let even_pre_blanking = self.vte.pre_blanking_in_half_lines();
        let starts_on_second_row = if self.latched_even_field {
            even_pre_blanking == odd_pre_blanking + 1
        } else {
            odd_pre_blanking == even_pre_blanking + 1
        };

        // The field with one extra half-line of pre-blanking starts on the
        // second framebuffer row. Either field can have that offset.
        if self.dcr.interlaced() && starts_on_second_row {
            self.latched_xfb_base.saturating_sub(stride)
        } else {
            self.latched_xfb_base
        }
    }

    pub fn xfb_addr(&self) -> u32 {
        if self.dcr.interlaced() && self.in_even_field() {
            if self.tfbl.page_offset() {
                self.bfbl.xfb_addr() << 5
            } else {
                self.bfbl.xfb_addr()
            }
        } else {
            if self.tfbl.page_offset() {
                self.tfbl.xfb_addr() << 5
            } else {
                self.tfbl.xfb_addr()
            }
        }
    }
}

crate::mmio_device_dispatch! {
    read = vi_read,
    write = vi_write,
    registers = [
        regs::VerticalTiming,
        regs::HorizontalTiming0,
        regs::HorizontalTiming1,
        regs::VerticalTimingOdd,
        regs::VerticalTimingEven,
        regs::DisplayConfiguration,
        regs::BurstBlankingEvenInterval,
        regs::BurstBlankingOddInterval,
        regs::TopFieldBase,
        regs::TopFieldBaseRight,
        regs::BottomFieldBase,
        regs::BottomFieldBaseRight,
        regs::DisplayPositionVertical,
        regs::DisplayPositionHorizontal,
        regs::DisplayPositionCombined,
        regs::DisplayInterrupt0,
        regs::DisplayInterrupt1,
        regs::DisplayInterrupt2,
        regs::DisplayInterrupt3,
        regs::DisplayLatch0,
        regs::DisplayLatch1,
        regs::HorizontalScalingWidth,
        regs::HorizontalScalingRegister,
        regs::FilterCoefficient0,
        regs::FilterCoefficient1,
        regs::FilterCoefficient2,
        regs::FilterCoefficient3,
        regs::FilterCoefficient4,
        regs::FilterCoefficient5,
        regs::FilterCoefficient6,
        regs::ViClockSelect,
        regs::ViDtvStatus,
        regs::ViUnknown70,
        regs::BorderHbe,
        regs::BorderHbs,
    ],
}

#[inline(always)]
pub fn ensure_half_line_scheduled<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>) {
    if !sys.vi.half_line_scheduled {
        let ticks_per_hl = sys.vi.ticks_per_half_line(SYSTEM);
        if ticks_per_hl > 0 {
            sys.vi.half_line_scheduled = true;
            sys.scheduler
                .schedule_in(ticks_per_hl, crate::scheduler::Handler::ViHalfLine);
        }
    }
}

pub fn half_line_handler<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>) {
    let prev_hl = sys.vi.half_line_count;
    sys.vi.on_half_line(sys.scheduler.cycles);
    sys.vi.half_line_scheduled = false;

    let curr_hl = sys.vi.half_line_count;
    if curr_hl != prev_hl {
        let (odd_av_start, odd_av_end) = sys.vi.odd_field_active_half_lines();
        let (even_av_start, even_av_end) = sys.vi.even_field_active_half_lines();

        if curr_hl == odd_av_start || curr_hl == even_av_start {
            sys.vi.latched_xfb_base = sys.vi.xfb_addr();
            sys.vi.latched_even_field = sys.vi.in_even_field();
        }

        // Present at the end of active video so copies made while
        // the field is scanning out are included (Another Code: R
        // copies its split XFB halves mid-frame).
        if curr_hl == odd_av_end || curr_hl == even_av_end {
            crate::flipper::gx::present_xfb(sys);
        }
    }

    self::ensure_half_line_scheduled(sys);
    self::refresh_interrupts(sys);
}

#[inline(always)]
pub fn refresh_interrupts<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>) {
    use crate::flipper::pi::InterruptFlag;

    if sys.vi.vi_interrupt_active() {
        sys.pi.assert_interrupt(InterruptFlag::Vi);
    } else {
        sys.pi.clear_interrupt(InterruptFlag::Vi);
    }
}

/// XFB is YUY2 (YCbCr 4:2:2): each 32 bit word = [Y0][Cb][Y1][Cr] (big endian).
/// One word covers two adjacent pixels sharing Cb and Cr.
pub(crate) fn yuyv_to_rgb(word: u32) -> [u32; 2] {
    let y0 = ((word >> 24) & 0xFF) as f32 - 16.0;
    let cb = ((word >> 16) & 0xFF) as f32 - 128.0;
    let y1 = ((word >> 8) & 0xFF) as f32 - 16.0;
    let cr = (word & 0xFF) as f32 - 128.0;

    let to_rgb = |y: f32| -> u32 {
        let r = (1.164 * y + 1.596 * cr).clamp(0.0, 255.0) as u32;
        let g = (1.164 * y - 0.813 * cr - 0.391 * cb).clamp(0.0, 255.0) as u32;
        let b = (1.164 * y + 2.018 * cb).clamp(0.0, 255.0) as u32;
        (r << 16) | (g << 8) | b
    };

    [to_rgb(y0), to_rgb(y1)]
}

/// Convert a pair of adjacent RGB8 pixels into one big-endian YUYV 4:2:2
/// macropixel `[Y0, Cb, Y1, Cr]` using BT.601 studio-swing coefficients.
#[inline]
pub(crate) fn rgb_pair_to_yuyv(p0: [u8; 3], p1: [u8; 3]) -> [u8; 4] {
    let [r0, g0, b0] = [p0[0] as i32, p0[1] as i32, p0[2] as i32];
    let [r1, g1, b1] = [p1[0] as i32, p1[1] as i32, p1[2] as i32];

    let y0 = (((66 * r0 + 129 * g0 + 25 * b0 + 128) >> 8) + 16).clamp(0, 255) as u8;
    let y1 = (((66 * r1 + 129 * g1 + 25 * b1 + 128) >> 8) + 16).clamp(0, 255) as u8;

    // Average the two pixels' chroma components before scaling by 256 (>> 9 = / 512).
    let r_sum = r0 + r1;
    let g_sum = g0 + g1;
    let b_sum = b0 + b1;
    let cb = (((-38 * r_sum - 74 * g_sum + 112 * b_sum + 256) >> 9) + 128).clamp(0, 255) as u8;
    let cr = (((112 * r_sum - 94 * g_sum - 18 * b_sum + 256) >> 9) + 128).clamp(0, 255) as u8;

    [y0, cb, y1, cr]
}

/// Encode a linear RGBA8 image into packed big-endian YUYV 4:2:2 rows for XFB
/// writeback. Because 4:2:2 packs two pixels per 4-byte macropixel, each row
/// emits `(width / 2) * 4` bytes and an odd `width` drops the trailing pixel.
pub fn encode_rgba_to_yuyv(rgba: &[u8], width: usize, height: usize) -> Vec<u8> {
    let pairs = width / 2;
    let row_bytes = pairs * 4;
    let mut out = vec![0u8; row_bytes * height];

    if pairs == 0 || height == 0 || rgba.len() < width * height * 4 {
        return out;
    }

    for y in 0..height {
        let src_row = &rgba[y * width * 4..][..pairs * 8];
        let dst_row = &mut out[y * row_bytes..][..row_bytes];
        for (pair, dst) in src_row.chunks_exact(8).zip(dst_row.chunks_exact_mut(4)) {
            let yuyv = rgb_pair_to_yuyv([pair[0], pair[1], pair[2]], [pair[4], pair[5], pair[6]]);
            dst.copy_from_slice(&yuyv);
        }
    }

    out
}

impl<const SYSTEM: SystemId> System<SYSTEM> {
    #[rustfmt::skip]
    pub fn render_xfb(&self) -> Vec<u32> {
        let video_format = self.vi.dcr.video_format();
        let width = video_format.columns();
        let height = video_format.lines();

        let mut pixels = vec![0u32; width * height];
        let xfb_addr = self.vi.xfb_addr();

        for i in 0..(width * height / 2) {
            let [p0, p1] = self::yuyv_to_rgb(self.mmio.phys_read_u32(xfb_addr + (i as u32) * 4));
            pixels[i * 2]     = p0;
            pixels[i * 2 + 1] = p1;
        }
        pixels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unpack_rgb(pixel: u32) -> [u8; 3] {
        [
            ((pixel >> 16) & 0xFF) as u8,
            ((pixel >> 8) & 0xFF) as u8,
            (pixel & 0xFF) as u8,
        ]
    }

    #[test]
    fn rgb_pair_to_yuyv_known_colors_and_roundtrip() {
        // Black and white are exact in studio-swing BT.601.
        assert_eq!(rgb_pair_to_yuyv([0, 0, 0], [0, 0, 0]), [16, 128, 16, 128]);
        assert_eq!(rgb_pair_to_yuyv([255, 255, 255], [255, 255, 255]), [235, 128, 235, 128]);

        // Solid colors should round-trip through yuyv_to_rgb within 2 LSBs.
        let samples = [
            [0, 0, 0],
            [255, 255, 255],
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [255, 255, 0],
            [0, 255, 255],
            [255, 0, 255],
            [128, 64, 192],
        ];
        for rgb in samples {
            let bytes = rgb_pair_to_yuyv(rgb, rgb);
            let [p0, p1] = yuyv_to_rgb(u32::from_be_bytes(bytes));
            assert_eq!(p0, p1);
            let decoded = unpack_rgb(p0);
            for c in 0..3 {
                assert!(
                    rgb[c].abs_diff(decoded[c]) <= 2,
                    "color {rgb:?} channel {c}: decoded {decoded:?} from {bytes:?}"
                );
            }
        }

        // Distinct luma values in a single macropixel preserve Y0/Y1 order.
        let bw = rgb_pair_to_yuyv([0, 0, 0], [255, 255, 255]);
        assert_eq!(bw, [16, 128, 235, 128]);
        let [p0, p1] = yuyv_to_rgb(u32::from_be_bytes(bw));
        assert_eq!(unpack_rgb(p0), [0, 0, 0]);
        assert!(unpack_rgb(p1).iter().all(|&c| c >= 254));
    }

    #[test]
    fn encode_rgba_to_yuyv_multi_row_and_odd_width() {
        // 4x2 image: row 0 = [black, white, red, red], row 1 = [green, green, blue, blue].
        let rgba: Vec<u8> = [
            [0, 0, 0, 255],
            [255, 255, 255, 255],
            [255, 0, 0, 255],
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [0, 0, 255, 255],
        ]
        .into_iter()
        .flatten()
        .collect();

        let encoded = encode_rgba_to_yuyv(&rgba, 4, 2);
        assert_eq!(encoded.len(), 16);
        assert_eq!(&encoded[0..4], &rgb_pair_to_yuyv([0, 0, 0], [255, 255, 255]));
        assert_eq!(&encoded[4..8], &rgb_pair_to_yuyv([255, 0, 0], [255, 0, 0]));
        assert_eq!(&encoded[8..12], &rgb_pair_to_yuyv([0, 255, 0], [0, 255, 0]));
        assert_eq!(&encoded[12..16], &rgb_pair_to_yuyv([0, 0, 255], [0, 0, 255]));

        // Odd width (3x1) emits one complete pair (4 bytes) and ignores the trailing pixel.
        let odd_rgba = [0, 0, 0, 255, 255, 255, 255, 255, 128, 128, 128, 255];
        let odd_encoded = encode_rgba_to_yuyv(&odd_rgba, 3, 1);
        assert_eq!(odd_encoded, rgb_pair_to_yuyv([0, 0, 0], [255, 255, 255]));
    }
}
