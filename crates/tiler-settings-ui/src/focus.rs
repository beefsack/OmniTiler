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
    focus.chain(reveal(Reveal::default()))
}

pub(crate) fn reveal_container<Message: Send + 'static>(id: &'static str) -> Task<Message> {
    reveal(Reveal {
        container: Some(Id::new(id)),
        ..Reveal::default()
    })
}

fn reveal<Message: Send + 'static>(operation: Reveal) -> Task<Message> {
    operate(operation).then(|y| {
        scroll_to(
            PAGE_SCROLL,
            AbsoluteOffset {
                x: None,
                y: Some(y),
            },
        )
    })
}

#[derive(Default)]
struct Reveal {
    page: Option<(Rectangle, Vector)>,
    container: Option<Id>,
    target: Option<f32>,
}

impl Reveal {
    fn set_target(&mut self, bounds: Rectangle) {
        if let Some((page, offset)) = self.page {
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
        if self.container.is_none() && focus.is_focused() {
            self.set_target(bounds);
        }
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if self.container.is_some() && self.container.as_ref() == id {
            self.set_target(bounds);
        }
    }

    fn finish(&self) -> Outcome<f32> {
        self.target.map_or(Outcome::None, Outcome::Some)
    }
}
