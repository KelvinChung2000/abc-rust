//! Parser for the subset of ABC's script syntax that Yosys `abc9` writes (`abc9_exe.cc`).
//!
//! Commands are separated by `;` and newlines outside double quotes, tokens by whitespace,
//! and a double-quoted token loses its quotes. `echo` keeps the raw rest of its command.

use std::num::{NonZeroU32, NonZeroUsize};
use std::path::PathBuf;

use thiserror::Error;

use crate::map::MapLutParams;
use crate::opt::sfm::MfsParams;
use crate::proof::dch::DchParams;
use crate::proof::scorr::CorrParams;
use crate::proof::verify::{VerifyMode, VerifyParams};
use crate::script::command::Command;

#[derive(Error, Clone, PartialEq, Eq, Debug)]
pub enum ScriptError {
    #[error(
        "`{name}` is not an ABC command abc-rust knows; supported are echo, time, read_lut, read_box, &read, &ps, &scorr, &sweep, &dc2, &dch, &if, &mfs, &write, &verify"
    )]
    UnknownCommand { name: String },
    #[error("`{command}` does not support flag `{flag}`")]
    UnsupportedFlag { command: String, flag: String },
    #[error("`{command}` is missing its path argument")]
    MissingArgument { command: String },
    #[error("`{command}` flag `{flag}` needs a value")]
    MissingFlagValue { command: String, flag: String },
    #[error("`{command}` requires flag `{flag}`")]
    RequiredFlag { command: String, flag: String },
    #[error("`{command}` takes one argument, but `{argument}` follows it")]
    UnexpectedArgument { command: String, argument: String },
    #[error("`{command}` flag `{flag}` expects a number, found `{value}`")]
    InvalidNumber {
        command: String,
        flag: String,
        value: String,
    },
    #[error("`{command}` flag `{flag}` must be positive")]
    ZeroValue { command: String, flag: String },
    #[error("`{command}` flags `{first}` and `{second}` cannot be combined")]
    ConflictingFlags {
        command: String,
        first: String,
        second: String,
    },
    #[error("unterminated double quote in `{statement}`")]
    UnterminatedQuote { statement: String },
}

/// Splits on `;` and newlines outside double quotes.
fn statements(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    for (i, ch) in text.char_indices() {
        match ch {
            '"' => quoted = !quoted,
            ';' | '\n' if !quoted => {
                out.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out.into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

fn tokenize(statement: &str) -> Result<Vec<String>, ScriptError> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quoted = false;
    for ch in statement.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                in_token = true;
            }
            c if c.is_whitespace() && !quoted => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            c => {
                current.push(c);
                in_token = true;
            }
        }
    }
    if quoted {
        return Err(ScriptError::UnterminatedQuote {
            statement: statement.to_owned(),
        });
    }
    if in_token {
        tokens.push(current);
    }
    Ok(tokens)
}

fn reject_flag(command: &str, flag: &str) -> ScriptError {
    ScriptError::UnsupportedFlag {
        command: command.to_owned(),
        flag: flag.to_owned(),
    }
}

/// Exactly one positional path and no flags.
fn single_path(command: &str, args: &[String]) -> Result<PathBuf, ScriptError> {
    if let Some(flag) = args.iter().find(|a| a.starts_with('-')) {
        return Err(reject_flag(command, flag));
    }
    match args {
        [path] => Ok(PathBuf::from(path)),
        [] => Err(ScriptError::MissingArgument {
            command: command.to_owned(),
        }),
        [_, extra, ..] => Err(ScriptError::UnexpectedArgument {
            command: command.to_owned(),
            argument: extra.clone(),
        }),
    }
}

fn no_args(command: &str, args: &[String]) -> Result<(), ScriptError> {
    match args.first() {
        None => Ok(()),
        Some(arg) if arg.starts_with('-') => Err(reject_flag(command, arg)),
        Some(arg) => Err(ScriptError::UnexpectedArgument {
            command: command.to_owned(),
            argument: arg.clone(),
        }),
    }
}

fn parse_if(args: &[String]) -> Result<MapLutParams, ScriptError> {
    const NAME: &str = "&if";
    let mut params = MapLutParams::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-W" | "-D" => {
                let value = args.next().ok_or_else(|| ScriptError::MissingFlagValue {
                    command: NAME.to_owned(),
                    flag: arg.clone(),
                })?;
                let number: f32 = value.parse().map_err(|_| ScriptError::InvalidNumber {
                    command: NAME.to_owned(),
                    flag: arg.clone(),
                    value: value.clone(),
                })?;
                if arg == "-W" {
                    params.wire_delay = number;
                } else {
                    params.delay_target = Some(number);
                }
            }
            "-a" => params.area_only = !params.area_only,
            // ABC verbosity only.
            "-v" => {}
            other if other.starts_with('-') => return Err(reject_flag(NAME, other)),
            other => {
                return Err(ScriptError::UnexpectedArgument {
                    command: NAME.to_owned(),
                    argument: other.to_owned(),
                });
            }
        }
    }
    Ok(params)
}

/// The `-W -C -S -t -v` options that Abc_CommandAbc9Sweep and Abc_CommandAbc9Dch share, applied
/// to `params`. `-C 0` and `-S 0` are ABC's "no limit". Returns `false` for any other argument.
fn parse_dch_option(
    name: &str,
    arg: &str,
    args: &mut std::slice::Iter<'_, String>,
    params: &mut DchParams,
) -> Result<bool, ScriptError> {
    let mut number = || -> Result<usize, ScriptError> {
        let value = args.next().ok_or_else(|| ScriptError::MissingFlagValue {
            command: name.to_owned(),
            flag: arg.to_owned(),
        })?;
        value.parse().map_err(|_| ScriptError::InvalidNumber {
            command: name.to_owned(),
            flag: arg.to_owned(),
            value: value.clone(),
        })
    };
    match arg {
        "-W" => {
            params.sim_words =
                NonZeroUsize::new(number()?).ok_or_else(|| ScriptError::ZeroValue {
                    command: name.to_owned(),
                    flag: arg.to_owned(),
                })?;
        }
        "-C" => {
            let limit = u64::try_from(number()?).expect("usize fits u64");
            params.conflict_limit = Some(limit).filter(|&limit| limit > 0);
        }
        "-S" => params.sat_var_max = Some(number()?).filter(|&max| max > 0),
        "-t" => params.simulate_tfo = !params.simulate_tfo,
        // ABC verbosity only.
        "-v" => {}
        _ => return Ok(false),
    }
    Ok(true)
}

fn reject_argument(name: &str, arg: &str) -> ScriptError {
    if arg.starts_with('-') {
        reject_flag(name, arg)
    } else {
        ScriptError::UnexpectedArgument {
            command: name.to_owned(),
            argument: arg.to_owned(),
        }
    }
}

/// Abc_CommandAbc9Sweep (abc.c) option parsing.
fn parse_sweep(args: &[String]) -> Result<DchParams, ScriptError> {
    const NAME: &str = "&sweep";
    let mut params = DchParams::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if !parse_dch_option(NAME, arg, &mut args, &mut params)? {
            return Err(reject_argument(NAME, arg));
        }
    }
    Ok(params)
}

/// Abc_CommandAbc9Dc2 (abc.c) option parsing: `-l` toggles level updating.
fn parse_dc2(args: &[String]) -> Result<Command, ScriptError> {
    const NAME: &str = "&dc2";
    let mut update_level = true;
    for arg in args {
        match arg.as_str() {
            "-l" => update_level = !update_level,
            // ABC verbosity only.
            "-v" => {}
            other => return Err(reject_argument(NAME, other)),
        }
    }
    Ok(Command::Dc2 { update_level })
}

/// Abc_CommandAbc9Dch (abc.c) option parsing. `-f` and `-r` toggle light synthesis and the
/// skipping of redundant-support choices. The other toggles (`-s -p -e -m -n -g -c -x -y`)
/// select code paths that are not ported and are rejected.
fn parse_dch(args: &[String]) -> Result<Command, ScriptError> {
    const NAME: &str = "&dch";
    let mut params = DchParams::default();
    let mut light_synthesis = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if parse_dch_option(NAME, arg, &mut args, &mut params)? {
            continue;
        }
        match arg.as_str() {
            "-f" => light_synthesis = !light_synthesis,
            "-r" => params.skip_redundant_support = !params.skip_redundant_support,
            other => return Err(reject_argument(NAME, other)),
        }
    }
    Ok(Command::Dch {
        light_synthesis,
        params,
    })
}

/// The value after `flag`. ABC's `atoi` reads garbage as 0; abc-rust rejects it.
fn flag_value<T: std::str::FromStr>(
    name: &str,
    flag: &str,
    args: &mut std::slice::Iter<'_, String>,
) -> Result<T, ScriptError> {
    let value = args.next().ok_or_else(|| ScriptError::MissingFlagValue {
        command: name.to_owned(),
        flag: flag.to_owned(),
    })?;
    value.parse().map_err(|_| ScriptError::InvalidNumber {
        command: name.to_owned(),
        flag: flag.to_owned(),
        value: value.clone(),
    })
}

/// Abc_CommandAbc9Scorr (abc.c) option parsing: `-F` and `-C` set the frames and the conflict
/// limit. `-F 0` passes ABC's check but the inductive step needs a frame, so it is rejected.
/// The other options (`-G -X -P -S -Z -p -k -r -e -c -q -o`) select code paths that are not
/// ported and are rejected.
fn parse_scorr(args: &[String]) -> Result<CorrParams, ScriptError> {
    const NAME: &str = "&scorr";
    let mut params = CorrParams::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-F" => {
                params.frames = flag_value(NAME, arg, &mut args)?;
                if params.frames == 0 {
                    return Err(ScriptError::ZeroValue {
                        command: NAME.to_owned(),
                        flag: arg.clone(),
                    });
                }
            }
            "-C" => params.conflict_limit = flag_value(NAME, arg, &mut args)?,
            // ABC verbosity only.
            "-v" | "-w" => {}
            other => return Err(reject_argument(NAME, other)),
        }
    }
    Ok(params)
}

/// Abc_CommandAbc9Mfs (abc.c) option parsing; `-D -M -C -N 0` are ABC's "no limit". `-l`
/// (`fUseDcs`) is not ported, and `-e` (`fMoreEffort`) is rejected although this path never
/// reads it, so a script that asks for it fails instead of running without it.
fn parse_mfs(args: &[String]) -> Result<MfsParams, ScriptError> {
    const NAME: &str = "&mfs";
    let mut params = MfsParams::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-W" => params.tfo_levels = flag_value(NAME, arg, &mut args)?,
            "-F" => params.fanout_max = flag_value(NAME, arg, &mut args)?,
            "-D" => {
                params.depth_max = Some(flag_value(NAME, arg, &mut args)?).filter(|&d| d > 0);
            }
            "-M" => {
                params.window_size_max = Some(flag_value(NAME, arg, &mut args)?).filter(|&m| m > 0);
            }
            "-L" => params.growth_level = flag_value(NAME, arg, &mut args)?,
            "-C" => {
                params.conflict_limit = Some(flag_value(NAME, arg, &mut args)?).filter(|&c| c > 0);
            }
            "-N" => {
                params.nodes_max = Some(flag_value(NAME, arg, &mut args)?).filter(|&n| n > 0);
            }
            "-d" => params.rr_only = !params.rr_only,
            "-a" => params.area_only = !params.area_only,
            "-b" => params.all_boxes = !params.all_boxes,
            // ABC verbosity only.
            "-v" | "-w" => {}
            other => return Err(reject_argument(NAME, other)),
        }
    }
    Ok(params)
}

fn parse_write(args: &[String]) -> Result<PathBuf, ScriptError> {
    const NAME: &str = "&write";
    let mut no_names = false;
    let mut positional = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-n" => no_names = true,
            flag if flag.starts_with('-') => return Err(reject_flag(NAME, flag)),
            _ => positional.push(arg.clone()),
        }
    }
    if !no_names {
        return Err(ScriptError::RequiredFlag {
            command: NAME.to_owned(),
            flag: "-n".to_owned(),
        });
    }
    single_path(NAME, &positional)
}

/// Abc_CommandAbc9Verify (abcCec.c) option parsing.
fn parse_verify(args: &[String]) -> Result<Command, ScriptError> {
    const NAME: &str = "&verify";
    let mut params = VerifyParams::default();
    let mut sequential = false;
    let mut obj_id_map = false;
    let mut spec = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-C" => {
                params.conflict_limit = NonZeroU32::new(flag_value(NAME, arg, &mut args)?)
                    .ok_or_else(|| ScriptError::ZeroValue {
                        command: NAME.to_owned(),
                        flag: arg.clone(),
                    })?;
            }
            "-s" => sequential = !sequential,
            "-y" => obj_id_map = !obj_id_map,
            "-v" => {}
            flag if flag.starts_with('-') => return Err(reject_flag(NAME, flag)),
            path if spec.is_none() => spec = Some(PathBuf::from(path)),
            extra => {
                return Err(ScriptError::UnexpectedArgument {
                    command: NAME.to_owned(),
                    argument: extra.to_owned(),
                });
            }
        }
    }
    params.mode = match (sequential, obj_id_map) {
        (true, true) => {
            return Err(ScriptError::ConflictingFlags {
                command: NAME.to_owned(),
                first: "-s".to_owned(),
                second: "-y".to_owned(),
            });
        }
        (true, false) => VerifyMode::Sequential,
        (false, obj_id_map) => VerifyMode::Combinational { obj_id_map },
    };
    Ok(Command::Verify { params, spec })
}

fn parse_statement(statement: &str) -> Result<Command, ScriptError> {
    if let Some(rest) = statement.strip_prefix("echo")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return Ok(Command::Echo(rest.trim().to_owned()));
    }
    let tokens = tokenize(statement)?;
    let (name, args) = tokens
        .split_first()
        .expect("empty statements are filtered out");
    let name = name.as_str();
    match name {
        "time" => no_args(name, args).map(|()| Command::Time),
        "read_lut" => single_path(name, args).map(Command::ReadLut),
        "read_box" => single_path(name, args).map(Command::ReadBox),
        "&read" => single_path(name, args).map(Command::ReadXaig),
        "&ps" => {
            let mut mapping = false;
            for arg in args {
                match arg.as_str() {
                    "-l" => mapping = true,
                    flag if flag.starts_with('-') => return Err(reject_flag(name, flag)),
                    other => {
                        return Err(ScriptError::UnexpectedArgument {
                            command: name.to_owned(),
                            argument: other.to_owned(),
                        });
                    }
                }
            }
            Ok(Command::PrintStats { mapping })
        }
        "&scorr" => parse_scorr(args).map(Command::Scorr),
        "&sweep" => parse_sweep(args).map(Command::Sweep),
        "&if" => parse_if(args).map(Command::MapLuts),
        "&mfs" => parse_mfs(args).map(Command::Mfs),
        "&write" => parse_write(args).map(Command::WriteAiger),
        "&dc2" => parse_dc2(args),
        "&dch" => parse_dch(args),
        "&verify" => parse_verify(args),
        _ => Err(ScriptError::UnknownCommand {
            name: name.to_owned(),
        }),
    }
}

pub fn parse_abc_script(text: &str) -> Result<Vec<Command>, ScriptError> {
    statements(text).into_iter().map(parse_statement).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case("&if -W 300 -D 2000 -v", Ok(MapLutParams { wire_delay: 300.0, delay_target: Some(2000.0), ..MapLutParams::default() }))]
    #[case("&if -R 10", Err(ScriptError::UnsupportedFlag { command: "&if".into(), flag: "-R".into() }))]
    #[case("&if -a", Ok(MapLutParams { area_only: true, ..MapLutParams::default() }))]
    #[case("strash", Err(ScriptError::UnknownCommand { name: "strash".into() }))]
    fn if_and_unsupported_cases(
        #[case] text: &str,
        #[case] expected: Result<MapLutParams, ScriptError>,
    ) {
        assert_eq!(
            parse_abc_script(text),
            expected.map(|params| vec![Command::MapLuts(params)])
        );
    }

    #[rstest]
    #[case("&sweep", Ok(DchParams::default()))]
    #[case("&sweep -W 4 -C 0 -S 0 -t -v", Ok(DchParams { sim_words: NonZeroUsize::new(4).unwrap(), conflict_limit: None, sat_var_max: None, simulate_tfo: false, ..DchParams::default() }))]
    #[case("&sweep -W 0", Err(ScriptError::ZeroValue { command: "&sweep".into(), flag: "-W".into() }))]
    #[case("&sweep -C", Err(ScriptError::MissingFlagValue { command: "&sweep".into(), flag: "-C".into() }))]
    #[case("&sweep -tv", Err(ScriptError::UnsupportedFlag { command: "&sweep".into(), flag: "-tv".into() }))]
    fn sweep_cases(#[case] text: &str, #[case] expected: Result<DchParams, ScriptError>) {
        assert_eq!(
            parse_abc_script(text),
            expected.map(|params| vec![Command::Sweep(params)])
        );
    }

    #[rstest]
    #[case("&dc2", Ok(Command::Dc2 { update_level: true }))]
    #[case("&dc2 -l -v", Ok(Command::Dc2 { update_level: false }))]
    #[case("&dc2 -b", Err(ScriptError::UnsupportedFlag { command: "&dc2".into(), flag: "-b".into() }))]
    #[case("&dch -f -r", Ok(Command::Dch { light_synthesis: true, params: DchParams::abc9_dch() }))]
    #[case("&dch -W 4 -C 0 -S 0 -t -r -r", Ok(Command::Dch { light_synthesis: false, params: DchParams { sim_words: NonZeroUsize::new(4).unwrap(), conflict_limit: None, sat_var_max: None, simulate_tfo: false, ..DchParams::default() } }))]
    #[case("&dch -e", Err(ScriptError::UnsupportedFlag { command: "&dch".into(), flag: "-e".into() }))]
    #[case("&dch -fr", Err(ScriptError::UnsupportedFlag { command: "&dch".into(), flag: "-fr".into() }))]
    #[case("&dch x", Err(ScriptError::UnexpectedArgument { command: "&dch".into(), argument: "x".into() }))]
    fn dc2_and_dch_cases(#[case] text: &str, #[case] expected: Result<Command, ScriptError>) {
        assert_eq!(
            parse_abc_script(text),
            expected.map(|command| vec![command])
        );
    }

    #[rstest]
    #[case("&scorr", Ok(Command::Scorr(CorrParams::default())))]
    #[case("&scorr -F 2 -C 0 -v -w", Ok(Command::Scorr(CorrParams { frames: 2, conflict_limit: 0, ..CorrParams::default() })))]
    #[case("&scorr -F 0", Err(ScriptError::ZeroValue { command: "&scorr".into(), flag: "-F".into() }))]
    #[case("&scorr -C x", Err(ScriptError::InvalidNumber { command: "&scorr".into(), flag: "-C".into(), value: "x".into() }))]
    #[case("&scorr -c", Err(ScriptError::UnsupportedFlag { command: "&scorr".into(), flag: "-c".into() }))]
    #[case("&scorr -S 100", Err(ScriptError::UnsupportedFlag { command: "&scorr".into(), flag: "-S".into() }))]
    #[case("&mfs", Ok(Command::Mfs(MfsParams::default())))]
    #[case("&mfs -W 2 -F 0 -D 0 -M 300 -L 1 -C 0 -N 10 -d -a -b -v -w", Ok(Command::Mfs(MfsParams { tfo_levels: 2, fanout_max: 0, depth_max: None, window_size_max: Some(300), growth_level: 1, conflict_limit: None, nodes_max: Some(10), rr_only: true, area_only: true, all_boxes: true, max_lut_size: None })))]
    #[case("&mfs -W", Err(ScriptError::MissingFlagValue { command: "&mfs".into(), flag: "-W".into() }))]
    #[case("&mfs -l", Err(ScriptError::UnsupportedFlag { command: "&mfs".into(), flag: "-l".into() }))]
    #[case("&mfs -e", Err(ScriptError::UnsupportedFlag { command: "&mfs".into(), flag: "-e".into() }))]
    fn scorr_and_mfs_cases(#[case] text: &str, #[case] expected: Result<Command, ScriptError>) {
        assert_eq!(
            parse_abc_script(text),
            expected.map(|command| vec![command])
        );
    }

    fn verify(mode: VerifyMode, conflict_limit: u32, spec: Option<&str>) -> Command {
        Command::Verify {
            params: VerifyParams {
                mode,
                conflict_limit: NonZeroU32::new(conflict_limit).unwrap(),
            },
            spec: spec.map(PathBuf::from),
        }
    }

    #[rstest]
    #[case("&verify", Ok(verify(VerifyMode::Combinational { obj_id_map: false }, 1000, None)))]
    #[case("&verify -s -v", Ok(verify(VerifyMode::Sequential, 1000, None)))]
    #[case("&verify -y -C 50 spec.xaig", Ok(verify(VerifyMode::Combinational { obj_id_map: true }, 50, Some("spec.xaig"))))]
    #[case("&verify -y -y", Ok(verify(VerifyMode::Combinational { obj_id_map: false }, 1000, None)))]
    #[case("&verify -s -y", Err(ScriptError::ConflictingFlags { command: "&verify".into(), first: "-s".into(), second: "-y".into() }))]
    #[case("&verify -d", Err(ScriptError::UnsupportedFlag { command: "&verify".into(), flag: "-d".into() }))]
    #[case("&verify -T 10", Err(ScriptError::UnsupportedFlag { command: "&verify".into(), flag: "-T".into() }))]
    #[case("&verify -C 0", Err(ScriptError::ZeroValue { command: "&verify".into(), flag: "-C".into() }))]
    #[case("&verify a b", Err(ScriptError::UnexpectedArgument { command: "&verify".into(), argument: "b".into() }))]
    fn verify_cases(#[case] text: &str, #[case] expected: Result<Command, ScriptError>) {
        assert_eq!(
            parse_abc_script(text),
            expected.map(|command| vec![command])
        );
    }

    #[test]
    fn quoted_path_and_echo() {
        let cmds =
            parse_abc_script("echo + read_box \"/a b/x.box\";\nread_box \"/a b/x.box\"").unwrap();
        assert_eq!(
            cmds,
            vec![
                Command::Echo("+ read_box \"/a b/x.box\"".into()),
                Command::ReadBox("/a b/x.box".into())
            ]
        );
    }
}
