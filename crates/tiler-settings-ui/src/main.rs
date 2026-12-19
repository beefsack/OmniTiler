#![forbid(unsafe_code)]

fn main() -> iced::Result {
    iced::application(boot, update, view)
        .title("OmniTiler Settings")
        .run()
}

fn boot() {}

fn update(_state: &mut (), _message: ()) {}

fn view(_state: &()) -> iced::Element<'_, ()> {
    iced::widget::text("").into()
}
