//! Invitation emails in English and Vietnamese.

use super::queries::InviteRole;
use crate::mail::{Language, Letter};

fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn role_label(language: Language, role: InviteRole) -> &'static str {
    match (language, role) {
        (Language::En, InviteRole::Editor) => "Editor",
        (Language::En, InviteRole::Viewer) => "Viewer",
        (Language::Vi, InviteRole::Editor) => "Người chỉnh sửa",
        (Language::Vi, InviteRole::Viewer) => "Người xem",
    }
}

pub fn invitation_letter(
    language: Language,
    project_name: &str,
    inviter_name: Option<&str>,
    role: InviteRole,
    link: &str,
) -> Letter {
    let role_name = role_label(language, role);
    let inviter = inviter_name.map(str::trim).filter(|name| !name.is_empty());

    let (subject, intro, action, note, lang_code) = match language {
        Language::En => {
            let intro_text = match inviter {
                Some(name) => format!(
                    "{name} invited you to join the project \"{project_name}\" on Data2Dash as {role_name}."
                ),
                None => format!(
                    "You were invited to join the project \"{project_name}\" on Data2Dash as {role_name}."
                ),
            };
            (
                "You are invited to a Data2Dash project",
                intro_text,
                "Open invitation",
                "This link works once, for 7 days, and only for an account with this verified email address. If you do not have an account yet, you can register first. If you did not expect this invitation, ignore this email.",
                "en",
            )
        }
        Language::Vi => {
            let intro_text = match inviter {
                Some(name) => format!(
                    "{name} đã mời bạn tham gia dự án \"{project_name}\" trên Data2Dash với vai trò {role_name}."
                ),
                None => format!(
                    "Bạn được mời tham gia dự án \"{project_name}\" trên Data2Dash với vai trò {role_name}."
                ),
            };
            (
                "Bạn được mời tham gia dự án Data2Dash",
                intro_text,
                "Mở lời mời",
                "Liên kết này chỉ dùng được một lần, trong 7 ngày, và chỉ dành cho tài khoản có địa chỉ email đã xác minh này. Nếu bạn chưa có tài khoản, hãy đăng ký trước. Nếu bạn không mong đợi lời mời này, hãy bỏ qua email này.",
                "vi",
            )
        }
    };

    let intro_html = escape_html(&intro);
    let html = format!(
        "<!doctype html>\n<html lang=\"{lang_code}\">\n\
         <head><meta charset=\"utf-8\"><title>{subject}</title></head>\n\
         <body style=\"font-family: sans-serif\">\n<p>{intro_html}</p>\n\
         <p><a href=\"{link}\">{action}</a></p>\n<p>{link}</p>\n<p>{note}</p>\n</body>\n</html>\n"
    );

    Letter {
        subject,
        text: format!("{intro}\n\n{action}:\n{link}\n\n{note}\n"),
        html,
    }
}
