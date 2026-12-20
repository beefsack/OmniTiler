use iced::advanced::widget::operation::{Focusable, Outcome, Scrollable};
use iced::advanced::widget::{Operation, operate};
use iced::widget::Id;
use iced::widget::operation::{AbsoluteOffset, focus_next, focus_previous, scroll_to};
use iced::{Rectangle, Task, Vector};

pub(crate) const PAGE_SCROLL: &str = "settings-page";

pub(crate) fn traverse<Message: Send + 'static>(backwards: bool) -> Task<Message> {
    let focus = if backwards {
        focus_previous()
    } else {
        focus_next()
    };
    focus.chain(operate(Reveal::default()).then(|y| {
        scroll_to(PAGE_SCROLL, AbsoluteOffset { x: None, y: Some(y) })
    }))
}

#[derive(Default)]
struct Reveal {
    page: Option<(Rectangle, Vector)>,
    target: Option<f32>,
}

impl Operation<f32> for Reveal {
    fn traverse(&mut self, children: &mut dyn FnMut(&mut dyn Operation<f32>)) {
        children(self);
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        _: Rectangle,
        translation: Vector,
        _: &mut dyn Scrollable,
    ) {
        if id == Some(&Id::new(PAGE_SCROLL)) {
            self.page = Some((bounds, translation));
        }
    }

    fn focusable(&mut self, _: Option<&Id>, bounds: Rectangle, focus: &mut dyn Focusable) {
        // The sidebar and fixed header precede the scrollable body.
        if let Some((page, offset)) = self.page
            && focus.is_focused()
        {
            let top = bounds.y - page.y;
            let bottom = top + bounds.height;
            self.target = if top < offset.y {
                Some(top.max(0.0))
            } else if bottom > offset.y + page.height {
                Some((bottom - page.height).min(top))
            } else {
                None
            };
        }
    }

    fn finish(&self) -> Outcome<f32> {
        self.target.map_or(Outcome::None, Outcome::Some)
    }
}
