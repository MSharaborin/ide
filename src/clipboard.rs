use std::io;

// Unit tests exercise editor shortcuts. PTY tests run the real copy path
// with a private pbcopy executable so neither suite modifies the pasteboard.
#[cfg(test)]
pub fn copy(_text: &str) -> io::Result<()> {
    Ok(())
}

#[cfg(not(test))]
pub fn copy(text: &str) -> io::Result<()> {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };

    let mut child = Command::new("pbcopy")
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let written = child.stdin.take().unwrap().write_all(text.as_bytes());
    let status = child.wait()?;
    written?;
    if !status.success() {
        return Err(io::Error::other(format!("pbcopy · {status}")));
    }
    Ok(())
}
