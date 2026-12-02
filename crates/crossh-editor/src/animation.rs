// 缓动函数：仅保留 scrollbar 可见性动画所需的出入曲线。
/// 立方缓出：快进慢出，用于进入动画。
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// 立方缓入：慢进快出，用于退出动画。
pub fn ease_in_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t
}
