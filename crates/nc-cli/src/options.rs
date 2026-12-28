//! Refuses arguments a command does not read. The commands' parsers look up
//! the options they know and would pass over anything else, so a mistyped
//! option would silently leave its default in force. The accepted options are
//! those of [`help`], which a test there keeps equal to what the parsers read.

use crate::help::{self, OptionDoc};

/// The command whose options `session` accepts besides its own.
const ENCODE: &str = "encode";
const SESSION: &str = "session";
/// How every option starts; a value never does (a negative number has one dash).
const OPTION_PREFIX: &str = "--";

/// The option `flag` of `command`, public or developer.
fn find(command: &str, flag: &str) -> Option<&'static OptionDoc> {
    let public = help::COMMANDS.iter().map(|c| (c.name, c.groups));
    public
        .chain(help::DEVELOPER.iter().copied())
        .filter(|(name, _)| *name == command || (command == SESSION && *name == ENCODE))
        .flat_map(|(_, groups)| groups)
        .flat_map(|group| group.options)
        .find(|option| option.flag == flag)
}

/// Check that `args` holds only options of `command`, each with the value it
/// needs. Repeated options and the values themselves are the parsers' to judge.
pub(crate) fn check(command: &str, args: &[String]) -> Result<(), String> {
    let mut rest = args.iter().peekable();
    while let Some(arg) = rest.next() {
        let Some(option) = find(command, arg) else {
            let what = if arg.starts_with('-') {
                "unknown option"
            } else {
                "unexpected argument"
            };
            return Err(format!(
                "{command}: {what} '{arg}' (`nanocodec help` lists the options)"
            ));
        };
        if option.value.is_empty() {
            continue;
        }
        let value = rest.next_if(|next| !next.starts_with(OPTION_PREFIX));
        let optional = option.value.starts_with('[');
        if value.is_none() && !optional {
            return Err(format!("{command}: {arg} needs a value ({})", option.value));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(command: &str, line: &str) -> Result<(), String> {
        let args: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
        check(command, &args)
    }

    #[test]
    fn a_mistyped_option_or_stray_argument_is_named() {
        let error = checked("encode", "--codec av1 --bitrat 500000").unwrap_err();
        assert!(error.contains("unknown option '--bitrat'"), "{error}");
        let error = checked("encode", "--frame-drop 1").unwrap_err();
        assert!(error.contains("unexpected argument '1'"), "{error}");
    }

    #[test]
    fn a_value_is_required_unless_optional() {
        let error = checked("encode", "--qp --codec av1").unwrap_err();
        assert!(error.contains("--qp needs a value"), "{error}");
        assert!(checked("encode", "--codec").is_err());
        checked("encode", "--film-grain --codec av1").unwrap();
        checked("encode", "--film-grain 0.5 --codec av1").unwrap();
        checked("encode", "--key-qp-offset -3 --input - --output -").unwrap();
    }

    #[test]
    fn each_command_takes_its_own_options() {
        checked("encode", "--dump-params").unwrap();
        checked("session", "--codec av1 --display out --dump-params").unwrap();
        assert!(checked("encode", "--display out").is_err());
        assert!(checked("extract", "--bitrate 500000").is_err());
    }
}
