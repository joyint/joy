// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use std::io::{Read, Write};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use joy_core::plugins::Error;

use crate::services::Exec;

const LONGEST: Duration = Duration::from_secs(20);
const LOOK_AGAIN: Duration = Duration::from_millis(20);

/// The programs installed on this machine, started directly and never through a
/// shell.
pub struct Programs;

impl Exec for Programs {
    fn run(
        &self,
        command: &[String],
        stdin: Option<&str>,
        within: Duration,
    ) -> Result<String, Error> {
        let (name, args) = command
            .split_first()
            .ok_or_else(|| Error::Invalid("the command is empty".into()))?;
        let program = joy_process::resolve(name)
            .ok_or_else(|| Error::NotFound(format!("{name} is not installed")))?;
        let failed = |e: std::io::Error| Error::Failed(format!("{name} does not run: {e}"));
        let mut child = joy_process::command(program)
            .args(args)
            .stdin(match stdin {
                Some(_) => Stdio::piped(),
                None => Stdio::null(),
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(failed)?;
        let fed = child.stdin.take().zip(stdin.map(str::to_string));
        if let Some((mut pipe, text)) = fed {
            std::thread::spawn(move || {
                let _ = pipe.write_all(text.as_bytes());
            });
        }
        let out = read_beside(child.stdout.take());
        let err = read_beside(child.stderr.take());
        let Some(well) = wait(&mut child, within.min(LONGEST)).map_err(failed)? else {
            return Err(Error::Failed(format!("{name} did not end in time")));
        };
        let (out, err) = (out.join(), err.join());
        let (out, err) = (out.unwrap_or_default(), err.unwrap_or_default());
        if !well {
            let said = err.lines().rfind(|line| !line.trim().is_empty());
            return Err(Error::Failed(format!(
                "{name} failed: {}",
                said.unwrap_or("it gave no reason").trim()
            )));
        }
        Ok(if out.trim().is_empty() { err } else { out })
    }
}

fn read_beside(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// Whether the program ended well, `None` when it was stopped for its time.
fn wait(child: &mut Child, limit: Duration) -> std::io::Result<Option<bool>> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status.success()));
        }
        if started.elapsed() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(LOOK_AGAIN);
    }
}
