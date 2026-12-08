//! What an SFTP server's listing waits on (issue 1379), asked in the app's own dialogs: the server's key the first time it is met,
//! and a password when none of the user's keys was taken. Answered, the folder is listed again.

use gpui_kit::*;
use rf_win::sftp::Question;

use crate::folder_view::FolderView;
use crate::t;

pub fn ask(q: Question, view: WeakEntity<FolderView>, window: &mut Window, cx: &mut App) {
    match q {
        Question::UnknownKey { target, algorithm, fingerprint } => {
            // (OpenSSH's own question, in the app's words: the fingerprint is what the user can check with the server's owner)
            let msg = format!(
                "{}\n\n{algorithm}\n{fingerprint}\n\n{}",
                t!("rustyfiles has not connected to {server} before and cannot tell that it is the server it claims to be. Its key:")
                    .replace("{server}", &target),
                t!("Trust it only if this is the server's fingerprint. Trusted, it is added to known_hosts, as ssh does."),
            );
            let answer = crate::prompt::ask(t!("Trust this server?"), msg, window, cx);
            cx.spawn(async move |cx| {
                if !answer.await.unwrap_or(false) {
                    return;
                }
                // (with the fingerprint shown: a key met meanwhile by another listing of the same server is not the one answered for)
                let trusted = cx.background_spawn(async move { rf_win::sftp::trust(&target, &fingerprint) }).await;
                let _ = view.update(cx, |v, cx| match trusted {
                    Ok(()) => v.refresh(cx),
                    Err(e) => v.show_error(format!("known_hosts: {e}"), cx),
                });
            })
            .detach();
        }
        Question::Password { target, wrong } => {
            use crate::prompt::{Button, Kind};
            let msg = if wrong { t!("The password was not accepted. Try again.") } else { t!("None of your SSH keys was accepted. The password is used for this connection only and is not saved.") };
            crate::prompt::show_secret(
                format!("{} — {target}", t!("Parola")),
                Some(msg.to_string()),
                t!("Parola").to_string(),
                vec![
                    Button::new(t!("Tamam"), Kind::Primary, move |text, _, cx| {
                        let pw = text.unwrap_or_default();
                        if pw.is_empty() {
                            return Err(t!("Parola boş olamaz").to_string());
                        }
                        rf_win::sftp::set_password(&target, pw);
                        let _ = view.update(cx, |v, cx| v.refresh(cx));
                        Ok(())
                    }),
                    Button::cancel(),
                ],
                window,
                cx,
            );
        }
    }
}
