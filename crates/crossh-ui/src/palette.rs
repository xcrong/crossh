//! UI-independent Crossh color tokens.
//!
//! Renderers convert [`Rgb`] into their native color type. Keeping the
//! palette here prevents GPUI and terminal surfaces from drifting apart.
//!
//! 2026 视觉基准（深石墨 + 薄荷）：层级从 canvas → sidebar → surface → raised
//! 逐级提亮，边框改为贴合底色的细线，不再用高亮蓝灰抢视觉。每个文本色在
//! canvas/sidebar/surface/raised/overlay 上均 ≥4.5:1（faint 在 overlay 上 4.5），
//! 强调色与语义色在五级底上均 ≥5.4:1，canvas 文字压在强调/语义色上 ≥7.9:1。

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
    // 最深一层，承载终端主区；比旧值再压暗一档，让文字、强调色与阴影都有呼吸空间。
    Rgb::from_hex(0x0f1216)
}

pub const fn sidebar() -> Rgb {
    // 侧栏与底栏共用：比 canvas 略亮，作为窗体外框 chrome。
    Rgb::from_hex(0x14181f)
}

pub const fn surface() -> Rgb {
    // 卡片 / 浮层主体：与 sidebar 有清晰一步的深度差。
    Rgb::from_hex(0x1a1f28)
}

pub const fn raised() -> Rgb {
    // 抬起的控件与选中底：按钮、输入框上方浮层、列表 hover。
    Rgb::from_hex(0x222834)
}

pub const fn border() -> Rgb {
    // 细发丝线：在 sidebar/surface 上可见但不成立视觉噪音。
    Rgb::from_hex(0x28313e)
}

pub const fn border_strong() -> Rgb {
    Rgb::from_hex(0x3c495a)
}

pub const fn overlay() -> Rgb {
    Rgb::from_hex(0x2a3240)
}

pub const fn text() -> Rgb {
    Rgb::from_hex(0xe9eef3)
}

pub const fn muted_text() -> Rgb {
    // 次级文字：全底 ≥5.7:1，可承载非关键说明与图标默认色。
    Rgb::from_hex(0xa2afbd)
}

pub const fn faint_text() -> Rgb {
    // 弱化文字：canvas 6.5:1 / raised 5.2:1 / overlay 4.5:1，仍达标，仅用于装饰性弱文案。
    Rgb::from_hex(0x8d9aa9)
}

pub const fn accent() -> Rgb {
    Rgb::from_hex(0x6fe3c4)
}

pub const fn accent_hover() -> Rgb {
    Rgb::from_hex(0x8bf0d4)
}

pub const fn accent_soft() -> Rgb {
    // 选中/激活底：低饱和深青，与 accent 边框或强调文字配合。
    Rgb::from_hex(0x14332d)
}

pub const fn info() -> Rgb {
    Rgb::from_hex(0x7fb9ff)
}

pub const fn warning() -> Rgb {
    Rgb::from_hex(0xf3c66b)
}

pub const fn danger() -> Rgb {
    Rgb::from_hex(0xf38c8c)
}

pub const fn danger_hover() -> Rgb {
    Rgb::from_hex(0xffaaaa)
}

pub const fn diff_add_bg() -> Rgb {
    Rgb::from_hex(0x112a20)
}

pub const fn diff_add_fg() -> Rgb {
    Rgb::from_hex(0x86e3ad)
}

pub const fn diff_del_bg() -> Rgb {
    Rgb::from_hex(0x331c1e)
}

pub const fn diff_del_fg() -> Rgb {
    Rgb::from_hex(0xf4a4a4)
}
