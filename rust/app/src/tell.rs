//! Messages that the system shows, whatever program the user is in.

use eframe::egui::Context;

/// Whatever the system says about why it can't.
type Problem = Box<dyn std::error::Error>;

/// Shows a message. Clicking it brings `window` to the front.
pub fn tell(title: &str, text: &str, window: Option<&Context>) -> Result<(), Problem> {
    here::tell(title, text, window)
}

/// Shows a message, and says what the system made of it.
pub fn check() -> Result<String, Problem> {
    tell(
        "Vocs 3D Studio",
        "This only checks that messages arrive.",
        None,
    )?;
    here::check()
}

#[cfg(windows)]
mod here {
    use super::{Context, Problem};
    use eframe::egui::ViewportCommand;
    use windows::{
        Data::Xml::Dom::XmlDocument,
        Foundation::TypedEventHandler,
        UI::Notifications::{ToastNotification, ToastNotificationManager},
        core::{HSTRING, h},
    };

    /// How Windows knows Studio. The setup program writes down its name and picture under this.
    const ID: &HSTRING = h!("Vocs3DStudio");

    pub fn tell(title: &str, text: &str, window: Option<&Context>) -> Result<(), Problem> {
        let document = XmlDocument::new()?;
        document.LoadXml(h!(
            "<toast><visual><binding template='ToastGeneric'><text/><text/></binding></visual></toast>"
        ))?;
        let places = document.GetElementsByTagName(h!("text"))?;
        for (place, text) in [title, text].into_iter().enumerate() {
            places
                .Item(place as u32)?
                .SetInnerText(&HSTRING::from(text))?;
        }
        let message = ToastNotification::CreateToastNotification(&document)?;
        if let Some(window) = window.cloned() {
            message.Activated(&TypedEventHandler::new(move |_, _| {
                window.send_viewport_cmd(ViewportCommand::Minimized(false));
                window.send_viewport_cmd(ViewportCommand::Focus);
                window.request_repaint();
                Ok(())
            }))?;
        }
        ToastNotificationManager::CreateToastNotifierWithId(ID)?.Show(&message)?;
        Ok(())
    }

    pub fn check() -> Result<String, Problem> {
        let started = std::time::Instant::now();
        let history = ToastNotificationManager::History()?;
        // It gets there in a moment, and only if Windows knows who it's from.
        while history.GetHistoryWithId(ID)?.Size()? == 0 {
            if started.elapsed().as_secs() > 20 {
                return Err("the message never arrived".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        history.ClearWithId(ID)?;
        Ok("the message arrived".to_owned())
    }
}

#[cfg(target_os = "macos")]
mod here {
    use super::{Context, Problem};
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest,
        UNUserNotificationCenter,
    };
    use studio_core::new_name;

    /// A click on it brings the app to the front by itself.
    pub fn tell(title: &str, text: &str, _: Option<&Context>) -> Result<(), Problem> {
        // Asking for the center ends a program that isn't an app.
        if NSBundle::mainBundle().bundleIdentifier().is_none() {
            return Err("only an app can show messages".into());
        }
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(text));
        let name = NSString::from_str(&new_name());
        let request =
            UNNotificationRequest::requestWithIdentifier_content_trigger(&name, &content, None);
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let own = center.clone();
        // The first time, the system asks the user.
        let answered = RcBlock::new(move |granted: Bool, _: *mut NSError| {
            if granted.as_bool() {
                own.addNotificationRequest_withCompletionHandler(&request, None);
            }
        });
        let options = UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound;
        center.requestAuthorizationWithOptions_completionHandler(options, &answered);
        Ok(())
    }

    /// Whether it's shown is up to the user, and nobody is there to say so.
    pub fn check() -> Result<String, Problem> {
        std::thread::sleep(std::time::Duration::from_secs(1));
        Ok("the system was asked".to_owned())
    }
}
