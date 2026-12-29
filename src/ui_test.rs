//! Open a typed GPUI test window with the same component root as the desktop app.
use gpui::*;
use gpui_kit::base::Root;

pub fn window<V: Render>(
    cx: &mut TestAppContext,
    size: Size<Pixels>,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> (WindowHandle<Root>, Entity<V>) {
    cx.update(gpui_kit::init);
    let mut content = None;
    let handle = cx.open_window(size, |window, cx| {
        let view = build(window, cx);
        content = Some(view.clone());
        Root::new(view, window, cx)
    });
    (handle, content.expect("GPUI did not build the test window"))
}
