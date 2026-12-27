mod client;
mod config;
#[cfg(target_os = "linux")]
mod eap;
mod packet;
mod runtime;
#[cfg(test)]
mod tests;
mod udp;

use config::{Config, Mode};
use lexopt::prelude::*;
use std::{error::Error, fs::File, io::Read, path::PathBuf, process::ExitCode};

const HELP: &str = "\
DrCOM client for OpenWrt
Usage: drcom -m dhcp|pppoe -c FILE [options]
  -m, --mode MODE      DHCP or PPPoE
  -c, --conf FILE      dogcom configuration
  -b, --bindip IP      local IPv4 address (default 0.0.0.0)
  -l, --log FILE       append events without raw packets
  -e, --eternal        reconnect indefinitely
  -v, --verbose        print packet names and sizes
  -d, --daemon         run in background (Linux)
  -x, --802.1x         authenticate on a wired interface (Linux)
      --interface IF   select the 802.1X interface (implies -x)
      --check          validate without starting the service
  -V, --version        print version
  -h, --help           print help";

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = lexopt::Parser::from_env();
    let (mut mode, mut conf, mut bind, mut log) = (None, None, None, None);
    let (mut verbose, mut eternal, mut check) = (false, false, false);
    #[cfg(target_os = "linux")]
    let (mut daemon, mut eap, mut interface) = (false, false, None);
    while let Some(arg) = args.next()? {
        match arg {
            Short('m') | Long("mode") => {
                mode = Some(match args.value()?.to_str() {
                    Some("dhcp") => Mode::Dhcp,
                    Some("pppoe") => Mode::Pppoe,
                    _ => return Err("Expected dhcp or pppoe".into()),
                })
            }
            Short('c') | Long("conf") => conf = Some(PathBuf::from(args.value()?)),
            Short('l') | Long("log") => log = Some(PathBuf::from(args.value()?)),
            Short('b') | Long("bindip") => bind = Some(args.value()?.parse()?),
            Short('e') | Long("eternal") => eternal = true,
            Short('v') | Long("verbose") => verbose = true,
            Long("check") => check = true,
            #[cfg(target_os = "linux")]
            Short('d') | Long("daemon") => daemon = true,
            #[cfg(target_os = "linux")]
            Short('x') | Long("802.1x") => eap = true,
            #[cfg(target_os = "linux")]
            Long("interface") => interface = Some(args.value()?.string()?),
            Short('V') | Long("version") => {
                println!("drcom {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Short('h') | Long("help") => {
                println!("{HELP}");
                return Ok(());
            }
            _ => return Err(arg.unexpected().into()),
        }
    }
    let mode = mode.ok_or(HELP)?;
    let path = conf.ok_or("Missing --conf")?;
    let mut text = String::new();
    File::open(&path)?.take(65537).read_to_string(&mut text)?;
    if text.len() > 65536 {
        return Err("Configuration exceeds 64 KiB".into());
    }
    let mut cfg = Config::parse(&text, mode)?;
    cfg.bind = bind.unwrap_or(cfg.bind);
    cfg.eternal |= eternal;
    #[cfg(target_os = "linux")]
    if (eap || interface.is_some()) && (cfg.user.is_empty() || cfg.password.is_empty()) {
        return Err("802.1X requires username and password".into());
    }
    if check {
        println!("Configuration OK");
        return Ok(());
    }

    let logger = runtime::Log::new(log.as_deref().or(cfg.log), verbose)?;
    #[cfg(target_os = "linux")]
    let _pid = daemon.then(runtime::daemon).transpose()?;
    runtime::signals()?;
    #[cfg(target_os = "linux")]
    let _link = if eap || interface.is_some() {
        Some(eap::authenticate(&cfg, interface.as_deref(), &logger)?)
    } else {
        None
    };
    if let Err(e) = client::run(&cfg, mode, &logger) {
        logger.event(format_args!("{e}"));
        return Err(e.into());
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("drcom: {e}");
            ExitCode::FAILURE
        }
    }
}
