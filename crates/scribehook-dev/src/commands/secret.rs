use std::io::{BufRead, IsTerminal};
use std::process::ExitCode;

use anyhow::{Result, bail};
use scribehook_core::secrets::SecretStore;

use crate::cli::{SecretAction, SecretArgs};
use crate::ctx::{Ctx, secret_err};

/// Reads one secret line. End of input and an empty line are errors, never a deletion.
fn read_value(mut input: impl BufRead) -> Result<String> {
    let mut line = String::new();
    let n = input.read_line(&mut line)?;
    let value = line.trim();
    if n == 0 || value.is_empty() {
        bail!("no value provided; use `secret delete` to remove a secret");
    }
    Ok(value.to_owned())
}

pub fn run(ctx: &Ctx, action: SecretAction) -> Result<ExitCode> {
    ctx.announce_service();
    match action {
        SecretAction::Set(args) => set(ctx, &args),
        SecretAction::Delete(args) => delete(ctx, &args),
    }
}

fn set(ctx: &Ctx, args: &SecretArgs) -> Result<ExitCode> {
    let key = args.key()?;
    let value = if std::io::stdin().is_terminal() {
        let typed = rpassword::prompt_password("Value (input is hidden): ")?;
        read_value(typed.as_bytes())?
    } else {
        read_value(std::io::stdin().lock())?
    };
    ctx.secrets.put(&key, &value).map_err(secret_err)?;
    println!("{} stored", key.account());
    Ok(ExitCode::SUCCESS)
}

fn delete(ctx: &Ctx, args: &SecretArgs) -> Result<ExitCode> {
    let key = args.key()?;
    ctx.secrets.delete(&key).map_err(secret_err)?;
    println!("{} deleted", key.account());
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_first_line_without_its_terminator() {
        assert_eq!(read_value(&b"abc\r\nrest"[..]).unwrap(), "abc");
        assert_eq!(read_value(&b"abc"[..]).unwrap(), "abc");
    }

    #[test]
    fn eof_and_empty_lines_are_errors() {
        assert!(read_value(&b""[..]).is_err());
        assert!(read_value(&b"\n"[..]).is_err());
        assert!(read_value(&b"\r\n"[..]).is_err());
        assert!(read_value(&b"  \t \r\n"[..]).is_err());
    }

    #[test]
    fn surrounding_whitespace_is_trimmed() {
        assert_eq!(read_value(&b"  abc \r\n"[..]).unwrap(), "abc");
    }
}
