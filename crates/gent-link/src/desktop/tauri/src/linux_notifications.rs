//! Submit private Inbox previews on the session bus. Passing a preview to
//! notify-send would expose message contents in the process argument list.
use serde_json::{Value, json};
use std::collections::HashMap;
use webkit2gtk::{
    gio,
    glib::{self, variant::ToVariant},
};

const SERVICE: &str = "org.freedesktop.Notifications";

fn parameters(banner: &Value) -> Option<glib::Variant> {
    let icon = banner["icon"].as_str()?;
    let title = banner["title"].as_str()?;
    // The summary is plain text. The body can be interpreted as markup.
    let body = glib::markup_escape_text(banner["body"].as_str()?);
    let hints = HashMap::from([(
        "desktop-entry",
        banner["desktop_entry"].as_str()?.to_variant(),
    )]);
    Some(
        (
            "Gent",
            0u32,
            icon,
            title,
            body.as_str(),
            Vec::<String>::new(),
            hints,
            -1i32,
        )
            .to_variant(),
    )
}

pub(super) fn notify(banner: &Value) {
    let attempt = banner["attempt"].clone();
    let params = parameters(banner);
    glib::MainContext::default().spawn_local(async move {
        let accepted = if let Some(params) = params
            && let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await
        {
            bus.call_future(
                Some(SERVICE),
                "/org/freedesktop/Notifications",
                SERVICE,
                "Notify",
                Some(&params),
                None,
                gio::DBusCallFlags::NONE,
                5000,
            )
            .await
            .is_ok_and(|v| v.get::<(u32,)>().is_some())
        } else {
            false
        };
        let _ = crate::protocol::write(
            &json!({"op":"notification_result","attempt":attempt,"accepted":accepted}),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_is_plain_text_and_has_no_background_actions() {
        let args = parameters(&json!({
            "title":"Build · Reply", "body":"A <b> & B", "icon":"/icon", "desktop_entry":"gent"
        }))
        .unwrap();
        assert_eq!(args.type_().as_str(), "(susssasa{sv}i)");
        assert_eq!(args.child_value(3).str(), Some("Build · Reply"));
        assert_eq!(args.child_value(4).str(), Some("A &lt;b&gt; &amp; B"));
        assert_eq!(args.child_value(5).n_children(), 0);
    }
}
