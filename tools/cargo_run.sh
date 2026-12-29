#!/bin/sh
# cargo for the "Run" buttons of rust-analyzer, see `rust-analyzer.runnables.command` in `.vscode/settings.json`
#
# `.cargo/config.toml` selects the target of the chip for everything. The tests of the HAL crate itself run on the computer, so
# they get its target instead. All other commands go to cargo as they are, such as the on-device tests of the `testsuite`.

if [ "$1" = test ]; then
    case " $* " in
        *" --target "*) ;;
        *" --package efm32-s1-hal "*)
            shift
            exec cargo test --target "$(rustc --print host-tuple)" "$@"
            ;;
    esac
fi
exec cargo "$@"
