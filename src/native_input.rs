//! Single-line native text editing, including clipboard, selection and IME.
use gpui::{prelude::*, *};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

actions!(
    still_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Copy,
        Cut,
        Paste
    ]
);
pub struct InputChanged;
pub struct Input {
    focus: FocusHandle,
    value: SharedString,
    placeholder: SharedString,
    anchor: usize,
    cursor: usize,
    marked: Option<Range<usize>>,
    line: Option<ShapedLine>,
    bounds: Option<Bounds<Pixels>>,
    offset: Pixels,
    selecting: bool,
    secret: bool,
    searchable: bool,
}
impl EventEmitter<InputChanged> for Input {}
impl Input {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            value: "".into(),
            placeholder: placeholder.into(),
            anchor: 0,
            cursor: 0,
            marked: None,
            line: None,
            bounds: None,
            offset: px(0.),
            selecting: false,
            secret: false,
            searchable: false,
        }
    }
    pub fn searchable(mut self) -> Self {
        self.searchable = true;
        self
    }
    pub fn secret(mut self) -> Self {
        self.secret = true;
        self
    }
    pub fn value(&self) -> &str {
        &self.value
    }
    pub fn set_placeholder(&mut self, placeholder: &'static str) {
        self.placeholder = placeholder.into();
    }
    pub fn set(&mut self, value: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.value = value.into();
        self.cursor = self.value.len();
        self.anchor = self.cursor;
        self.marked = None;
        self.offset = px(0.);
        cx.emit(InputChanged);
        cx.notify();
    }
    pub fn bind_keys(cx: &mut App) {
        cx.bind_keys([
            KeyBinding::new("backspace", Backspace, Some("StillInput")),
            KeyBinding::new("delete", Delete, Some("StillInput")),
            KeyBinding::new("left", Left, Some("StillInput")),
            KeyBinding::new("right", Right, Some("StillInput")),
            KeyBinding::new("shift-left", SelectLeft, Some("StillInput")),
            KeyBinding::new("shift-right", SelectRight, Some("StillInput")),
            KeyBinding::new("ctrl-a", SelectAll, Some("StillInput")),
            KeyBinding::new("ctrl-c", Copy, Some("StillInput")),
            KeyBinding::new("ctrl-x", Cut, Some("StillInput")),
            KeyBinding::new("ctrl-v", Paste, Some("StillInput")),
            KeyBinding::new("home", Home, Some("StillInput")),
            KeyBinding::new("end", End, Some("StillInput")),
        ]);
    }
    fn range(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }
    fn previous(&self) -> usize {
        self.value
            .grapheme_indices(true)
            .rev()
            .find(|(i, _)| *i < self.cursor)
            .map(|(i, _)| i)
            .unwrap_or(0)
    }
    fn next(&self) -> usize {
        self.value
            .grapheme_indices(true)
            .find(|(i, _)| *i > self.cursor)
            .map(|(i, _)| i)
            .unwrap_or(self.value.len())
    }
    fn move_cursor(&mut self, position: usize, select: bool, cx: &mut Context<Self>) {
        self.cursor = position;
        if !select {
            self.anchor = position;
        }
        cx.notify();
    }
    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        let pos = if self.anchor == self.cursor {
            self.previous()
        } else {
            self.range().start
        };
        self.move_cursor(pos, false, cx);
    }
    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        let pos = if self.anchor == self.cursor {
            self.next()
        } else {
            self.range().end
        };
        self.move_cursor(pos, false, cx);
    }
    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(self.previous(), true, cx);
    }
    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(self.next(), true, cx);
    }
    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.anchor = 0;
        self.move_cursor(self.value.len(), true, cx);
    }
    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(0, false, cx);
    }
    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(self.value.len(), false, cx);
    }
    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.cursor == self.anchor {
            self.anchor = self.previous();
        }
        self.replace_text_in_range(None, "", window, cx);
    }
    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.cursor == self.anchor {
            self.anchor = self.next();
        }
        self.replace_text_in_range(None, "", window, cx);
    }
    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if self.cursor != self.anchor {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.value[self.range()].to_owned(),
            ));
        }
    }
    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        self.copy(&Copy, window, cx);
        self.replace_text_in_range(None, "", window, cx);
    }
    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text, window, cx);
        }
    }
    fn display_index(&self, index: usize) -> usize {
        if self.secret {
            self.value[..index].chars().count() * 3
        } else {
            index
        }
    }
    fn content_index(&self, index: usize) -> usize {
        if self.secret {
            self.value
                .char_indices()
                .nth(index / 3)
                .map(|(i, _)| i)
                .unwrap_or(self.value.len())
        } else {
            index.min(self.value.len())
        }
    }
    fn at_point(&self, point: Point<Pixels>) -> usize {
        match (&self.line, self.bounds) {
            (Some(line), Some(bounds)) if !self.value.is_empty() => {
                self.content_index(line.closest_index_for_x(point.x - bounds.left() + self.offset))
            }
            _ => 0,
        }
    }
    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        self.selecting = true;
        if event.click_count > 1 {
            self.anchor = 0;
            self.cursor = self.value.len();
            cx.notify();
        } else {
            self.move_cursor(self.at_point(event.position), event.modifiers.shift, cx);
        }
    }
    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }
    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting {
            self.move_cursor(self.at_point(event.position), true, cx);
        }
    }
    fn from_utf16(text: &str, offset: usize) -> usize {
        let mut u = 0;
        for (i, ch) in text.char_indices() {
            if u >= offset {
                return i;
            }
            u += ch.len_utf16();
        }
        text.len()
    }
    fn to_utf16(&self, offset: usize) -> usize {
        self.value[..offset.min(self.value.len())]
            .encode_utf16()
            .count()
    }
    fn decode_range(&self, range: Range<usize>) -> Range<usize> {
        Self::from_utf16(&self.value, range.start)..Self::from_utf16(&self.value, range.end)
    }
    fn edit(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        let clean: String = text
            .chars()
            .map(|c| {
                if c == '\n' || c == '\r' || c == '\t' {
                    ' '
                } else {
                    c
                }
            })
            .collect();
        self.value = format!(
            "{}{}{}",
            &self.value[..range.start],
            clean,
            &self.value[range.end..]
        )
        .into();
        self.cursor = range.start + clean.len();
        self.anchor = self.cursor;
        cx.emit(InputChanged);
        cx.notify();
    }
}
impl Focusable for Input {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl EntityInputHandler for Input {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.decode_range(range);
        *actual = Some(self.to_utf16(range.start)..self.to_utf16(range.end));
        Some(self.value[range].to_owned())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let range = self.range();
        Some(UTF16Selection {
            range: self.to_utf16(range.start)..self.to_utf16(range.end),
            reversed: self.cursor < self.anchor,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked
            .as_ref()
            .map(|r| self.to_utf16(r.start)..self.to_utf16(r.end))
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }
    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|r| self.decode_range(r))
            .or(self.marked.take())
            .unwrap_or_else(|| self.range());
        self.edit(range, text, cx);
        self.marked = None;
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|r| self.decode_range(r))
            .or(self.marked.take())
            .unwrap_or_else(|| self.range());
        let start = range.start;
        self.edit(range, text, cx);
        self.marked = if text.is_empty() {
            None
        } else {
            Some(start..self.cursor)
        };
        if let Some(selected) = selected {
            self.anchor = start + Self::from_utf16(text, selected.start);
            self.cursor = start + Self::from_utf16(text, selected.end);
        }
    }
    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let bounds = self.bounds?;
        let line = self.line.as_ref()?;
        let range = self.decode_range(range);
        Some(Bounds::from_corners(
            point(
                bounds.left() + line.x_for_index(self.display_index(range.start)) - self.offset,
                bounds.top(),
            ),
            point(
                bounds.left() + line.x_for_index(self.display_index(range.end)) - self.offset,
                bounds.bottom(),
            ),
        ))
    }
    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.to_utf16(self.at_point(point)))
    }
}

struct InputElement(Entity<Input>);
struct InputPaint {
    line: ShapedLine,
    offset: Pixels,
    selection: Option<PaintQuad>,
    cursor: PaintQuad,
}
impl IntoElement for InputElement {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}
impl Element for InputElement {
    type RequestLayoutState = ();
    type PrepaintState = InputPaint;
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = px(24.).into();
        (window.request_layout(style, [], cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> InputPaint {
        let input = self.0.read(cx);
        let style = window.text_style();
        let empty = input.value.is_empty();
        let text = if empty {
            input.placeholder.clone()
        } else if input.secret {
            "•".repeat(input.value.chars().count()).into()
        } else {
            input.value.clone()
        };
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color: if empty {
                rgb(0x89849c).into()
            } else {
                style.color
            },
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window.text_system().shape_line(
            text,
            style.font_size.to_pixels(window.rem_size()),
            &[run],
            None,
        );
        let cursor_x = line.x_for_index(input.display_index(input.cursor));
        let mut offset = input.offset;
        if cursor_x - offset > bounds.size.width - px(3.) {
            offset = cursor_x - bounds.size.width + px(3.);
        }
        if cursor_x < offset {
            offset = cursor_x;
        }
        offset = offset.max(px(0.));
        let range = input.range();
        let selection = if range.is_empty() {
            None
        } else {
            Some(fill(
                Bounds::from_corners(
                    point(
                        bounds.left() + line.x_for_index(input.display_index(range.start)) - offset,
                        bounds.top(),
                    ),
                    point(
                        bounds.left() + line.x_for_index(input.display_index(range.end)) - offset,
                        bounds.bottom(),
                    ),
                ),
                rgba(0x9f86ff66),
            ))
        };
        let cursor = fill(
            Bounds::new(
                point(bounds.left() + cursor_x - offset, bounds.top()),
                size(px(1.5), bounds.size.height),
            ),
            rgb(0xb7a3ff),
        );
        InputPaint {
            line,
            offset,
            selection,
            cursor,
        }
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        paint: &mut InputPaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.0.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.0.clone()), cx);
        if focus.is_focused(window) {
            if let Some(selection) = paint.selection.take() {
                window.paint_quad(selection);
            }
        }
        let _ = paint.line.paint(
            point(bounds.left() - paint.offset, bounds.top()),
            px(24.),
            window,
            cx,
        );
        if focus.is_focused(window) && self.0.read(cx).range().is_empty() {
            window.paint_quad(paint.cursor.clone());
        }
        self.0.update(cx, |input, _| {
            input.line = Some(paint.line.clone());
            input.bounds = Some(bounds);
            input.offset = paint.offset;
        });
    }
}
impl Render for Input {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("input")
            .w_full()
            .min_w_0()
            .h(px(44.))
            .px_3()
            .py(px(10.))
            .rounded_lg()
            .bg(rgb(0x242232))
            .border_1()
            .border_color(rgb(0x393548))
            .text_color(rgb(0xf0edfa))
            .text_size(px(13.))
            .line_height(px(24.))
            .overflow_hidden()
            .cursor(CursorStyle::IBeam)
            .key_context("StillInput")
            .track_focus(&self.focus)
            .focus(|s| s.border_color(rgb(0xb7a3ff)))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .flex()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(InputElement(cx.entity())),
            )
            .when(self.searchable && !self.value.is_empty(), |row| {
                row.child(
                    div()
                        .id("clear-search")
                        .ml_1()
                        .size(px(24.))
                        .flex_shrink_0()
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(18.))
                        .cursor_pointer()
                        .focusable()
                        .tab_index(0)
                        .hover(|style| style.bg(rgb(0x393548)))
                        .focus(|style| style.bg(rgb(0x393548)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set("", cx);
                            window.focus(&this.focus);
                            cx.stop_propagation();
                        }))
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                this.set("", cx);
                                window.focus(&this.focus);
                                cx.stop_propagation();
                            }
                        }))
                        .child("×"),
                )
            })
    }
}
