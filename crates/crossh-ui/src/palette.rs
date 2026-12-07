//! UI-independent Crossh color tokens.
//!
//! Renderers convert [`Rgb`] into their native color type. Keeping the
//! palette here prevents GPUI and terminal surfaces from drifting apart.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(u32);

impl Rgb {
    pub const fn from_hex(value: u32) -> Self {
        Self(value & 0x00ff_ffff)
    }

    pub const fn hex(self) -> u32 {
        self.0
    }

    pub const fn channels(self) -> (u8, u8, u8) {
        ((self.0 >> 16) as u8, (self.0 >> 8) as u8, self.0 as u8)
    }
}

pub const fn canvas() -> Rgb {
    // 视觉分层：canvas 最深，承载终端主区；sidebar/surface/raised 逐级提亮，
    // 让侧栏与主区、卡片与底之间有明确深度差，同属深石墨不跳色。
    Rgb::from_hex(0x1f242a)
}

pub const fn sidebar() -> Rgb {
    Rgb::from_hex(0x282e36)
}

pub const fn surface() -> Rgb {
    Rgb::from_hex(0x303942)
}

pub const fn raised() -> Rgb {
    Rgb::from_hex(0x3a4550)
}

pub const fn border() -> Rgb {
    // 1px 线在深底上可见但不抢眼：比 surface 高一阶，比文字低得多。
    Rgb::from_hex(0x43525f)
}

pub const fn border_strong() -> Rgb {
    Rgb::from_hex(0x5a6b7d)
}

pub const fn overlay() -> Rgb {
    Rgb::from_hex(0x3c4652)
}

pub const fn text() -> Rgb {
    Rgb::from_hex(0xe7edf1)
}

pub const fn muted_text() -> Rgb {
    // 小字在 raised/overlay 上约 3.9:1，不足 4.5:1，只用于非关键辅助信息；
    // 关键小字请用 text。
    Rgb::from_hex(0x9aa6b0)
}

pub const fn faint_text() -> Rgb {
    // 辅助文字在内容/侧栏/浮层背景上均需 ≥4.5:1，不再叠加透明度。
    // 实测 canvas(0x1f242a) 上约 5.8:1 达标；raised/overlay 上不足，仅用于装饰性弱文案。
    Rgb::from_hex(0x939fab)
}

pub const fn accent() -> Rgb {
    Rgb::from_hex(0x7de0bd)
}

pub const fn accent_hover() -> Rgb {
    Rgb::from_hex(0x95efd0)
}

pub const fn accent_soft() -> Rgb {
    // 选中底比旧值略提亮，在深底上更通透，与 accent 边框配合不发闷。
    Rgb::from_hex(0x1d443c)
}

pub const fn info() -> Rgb {
    Rgb::from_hex(0x87bfff)
}

pub const fn warning() -> Rgb {
    Rgb::from_hex(0xf3c66e)
}

pub const fn danger() -> Rgb {
    Rgb::from_hex(0xf28b8b)
}

pub const fn danger_hover() -> Rgb {
    Rgb::from_hex(0xffa4a4)
}

pub const fn diff_add_bg() -> Rgb {
    Rgb::from_hex(0x1c3327)
}

pub const fn diff_add_fg() -> Rgb {
    Rgb::from_hex(0x8fe3b0)
}

pub const fn diff_del_bg() -> Rgb {
    Rgb::from_hex(0x3a2222)
}

pub const fn diff_del_fg() -> Rgb {
    Rgb::from_hex(0xf2a2a2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_tokens_expose_expected_channels() {
        assert_eq!(canvas().channels(), (31, 36, 42));
        assert_eq!(accent().channels(), (125, 224, 189));
        assert_eq!(danger().hex(), 0xf28b8b);
    }
}
