#!/bin/bash
# A C compiler for olang-aot that builds with AddressSanitizer and
# UndefinedBehaviorSanitizer: `CC=olang-aot/tools/cc-sanitize.sh olang-aot
# build ...`. The real compiler is $SANITIZE_CC (default cc). Every
# sanitizer finding stops the program, so it shows as a failure.
exec "${SANITIZE_CC:-cc}" -fsanitize=address,undefined -fno-sanitize-recover=all \
    -fno-omit-frame-pointer -g "$@"
