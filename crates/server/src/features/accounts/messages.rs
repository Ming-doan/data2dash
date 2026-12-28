//! The emails about accounts, in each language.

use crate::mail::{Language, Letter};

/// An email with its one link.
pub enum Notice<'a> {
    Confirm(&'a str),
    ResetPassword(&'a str),
    /// Somebody registered with the address of a confirmed account.
    AlreadyRegistered(&'a str),
}

struct Words {
    subject: &'static str,
    intro: &'static str,
    action: &'static str,
    note: &'static str,
}

pub fn letter(language: Language, notice: Notice<'_>) -> Letter {
    let (words, link) = match notice {
        Notice::Confirm(link) => (confirm(language), link),
        Notice::ResetPassword(link) => (reset_password(language), link),
        Notice::AlreadyRegistered(link) => (already_registered(language), link),
    };
    let Words {
        subject,
        intro,
        action,
        note,
    } = words;
    let code = match language {
        Language::En => "en",
        Language::Vi => "vi",
    };
    // The link is our own address and a token in hex, so nothing needs escaping.
    let html = format!(
        "<!doctype html>\n<html lang=\"{code}\">\n\
         <head><meta charset=\"utf-8\"><title>{subject}</title></head>\n\
         <body style=\"font-family: sans-serif\">\n<p>{intro}</p>\n\
         <p><a href=\"{link}\">{action}</a></p>\n<p>{link}</p>\n<p>{note}</p>\n</body>\n</html>\n"
    );
    Letter {
        subject,
        text: format!("{intro}\n\n{action}:\n{link}\n\n{note}\n"),
        html,
    }
}

fn confirm(language: Language) -> Words {
    match language {
        Language::En => Words {
            subject: "Confirm your email address",
            intro: "Someone, probably you, asked for a Data2Dash account with this email \
                    address. Open this link and choose a password to finish.",
            action: "Choose a password",
            note: "The link works once, for 24 hours. If it was not you, ignore this email. \
                   Nothing happens: nobody can use an account with your address without this \
                   link.",
        },
        Language::Vi => Words {
            subject: "Xác nhận địa chỉ email của bạn",
            intro: "Có người, có lẽ là bạn, muốn tạo tài khoản Data2Dash bằng địa chỉ email \
                    này. Mở liên kết này và chọn mật khẩu để hoàn tất.",
            action: "Chọn mật khẩu",
            note: "Liên kết chỉ dùng được một lần, trong 24 giờ. Nếu không phải bạn, hãy bỏ qua \
                   email này. Sẽ không có gì xảy ra: không có liên kết này, không ai dùng được \
                   tài khoản với địa chỉ của bạn.",
        },
    }
}

fn reset_password(language: Language) -> Words {
    match language {
        Language::En => Words {
            subject: "Set a new password",
            intro: "Someone asked for a new password for your Data2Dash account.",
            action: "Set a new password",
            note: "The link works once, for 30 minutes. If you did not ask for it, ignore this \
                   email. Your password stays the same.",
        },
        Language::Vi => Words {
            subject: "Đặt mật khẩu mới",
            intro: "Có người yêu cầu đặt mật khẩu mới cho tài khoản Data2Dash của bạn.",
            action: "Đặt mật khẩu mới",
            note: "Liên kết chỉ dùng được một lần, trong 30 phút. Nếu bạn không yêu cầu, hãy bỏ \
                   qua email này. Mật khẩu của bạn không thay đổi.",
        },
    }
}

fn already_registered(language: Language) -> Words {
    match language {
        Language::En => Words {
            subject: "You already have an account",
            intro: "Someone tried to register with this email address, but it already has a \
                    Data2Dash account.",
            action: "Log in",
            note: "If you forgot your password, ask for a new one on the login page. If this was \
                   not you, ignore this email. Nothing happens to your account.",
        },
        Language::Vi => Words {
            subject: "Bạn đã có tài khoản",
            intro: "Có người đã thử đăng ký bằng địa chỉ email này, nhưng địa chỉ này đã có tài \
                    khoản Data2Dash.",
            action: "Đăng nhập",
            note: "Nếu bạn quên mật khẩu, hãy yêu cầu mật khẩu mới ở trang đăng nhập. Nếu không \
                   phải bạn, hãy bỏ qua email này. Tài khoản của bạn không thay đổi.",
        },
    }
}
