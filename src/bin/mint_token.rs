//! Prints a signed token for local use: `mint_token <subject> <reader|writer|admin> <seconds>`.
//! The secret comes from the JWT_SECRET environment variable.

use invoice_api_rust::auth::{Role, Tokens};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [subject, role, seconds] = args.as_slice() else {
        eprintln!("usage: mint_token <subject> <reader|writer|admin> <seconds>");
        std::process::exit(2);
    };
    let Some(role) = Role::parse(role) else {
        eprintln!("role must be reader, writer or admin");
        std::process::exit(2);
    };
    let Ok(seconds) = seconds.parse::<u64>() else {
        eprintln!("seconds must be a whole number");
        std::process::exit(2);
    };
    let secret = std::env::var("JWT_SECRET").unwrap_or_default();
    let tokens = match Tokens::new(&secret) {
        Ok(tokens) => tokens,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    println!("{}", tokens.issue(subject, role, seconds));
}
