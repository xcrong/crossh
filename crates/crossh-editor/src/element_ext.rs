use gpui::{App, Bounds, ParentElement, Pixels, Styled as _, Window, canvas};

/// 以预绘制回调扩展父元素。
pub trait ElementExt: ParentElement + Sized {
    /// 在预绘制阶段以元素实际边框调用回调。
    fn on_prepaint<F>(self, callback: F) -> Self
    where
        F: FnOnce(Bounds<Pixels>, &mut Window, &mut App) + 'static,
    {
        self.child(
            canvas(
                move |bounds, window, cx| callback(bounds, window, cx),
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
    }
}

impl<T: ParentElement> ElementExt for T {}
