export INSTA_YAML_BLOCK_STYLE := "1"

build:
    cargo build --release

build-debug:
    cargo build

grammar:
    npm --prefix editors/tree-sitter-lisette ci
    npm --prefix editors/tree-sitter-lisette run build

# `fast_*` tests: the compiler and language server as a library, without `lis` or Go.
test-fast profile="test":
    cargo test --profile {{profile}} -p tests --locked --test fast_suite --test fast_lsp --test fast_release -- --format terse

# Unit tests inside each crate.
test-unit:
    cargo test --workspace --lib --bins --locked -- --format terse
    cargo test -p lisette --bins --locked --features self-upgrade -- --format terse

test-infer:
    cargo test -p tests --test fast_suite infer_tests

test-watch:
    cargo watch -x "test -p tests --test fast_suite"

snap-review:
    cargo insta review

snap-accept:
    cargo insta accept --all

# `cli_*` tests: `lis` CLI commands on small projects.
test-cli:
    cargo build -p lisette --locked
    cd bindgen && go build -o bin/bindgen .
    LIS_REQUIRE_GO=1 cargo test -p tests --locked \
        --test cli_language \
        --test cli_run \
        --test cli_cross \
        --test cli_library \
        --test cli_go_dependencies \
        --test cli_external_tests \
        --test cli_learn \
        --test cli_lsp \
        -- --format terse

# `go_*` tests: Lisette against the Go toolchain. Name tests to run only those, e.g. `just test-go go_emit`.
test-go +tests="go_emit go_rejections go_equivalents":
    LIS_REQUIRE_GO=1 cargo test --profile go-tests -p tests --locked {{prepend("--test ", tests)}} -- --nocapture

# `fuzz_*` tests: random changes to test programs. `seconds` limits the run.
test-fuzz seconds="600":
    LIS_REQUIRE_FUZZ=1 LIS_REQUIRE_GO=1 FUZZ_SECONDS={{seconds}} cargo test --release -p tests --locked --test fuzz_emit -- --nocapture

# Full local verification gate (no CI): formatting, clippy, unit/fast/LSP/CLI tests, Go emit/rejection/equivalence tests,
# bindgen/prelude tests (with -race), and emitter fuzzing. Fails rather than skipping if `go` or `FUZZ_SECONDS` is missing.
# Note: bindgen Go tests must use the pinned Go toolchain (`_pinned-go-toolchain`), not a newer system Go.
verify fuzz_seconds="120":
    just format-check
    just lint
    just test-unit
    just test-fast
    LIS_REQUIRE_GO=1 just test-cli
    LIS_REQUIRE_GO=1 just test-go
    LIS_REQUIRE_GO=1 LIS_REQUIRE_FUZZ=1 just test-fuzz {{fuzz_seconds}}
    cd bindgen && GOTOOLCHAIN={{_pinned-go-toolchain}} go vet ./... && GOTOOLCHAIN={{_pinned-go-toolchain}} go test ./...
    cd prelude && GOTOOLCHAIN={{_pinned-go-toolchain}} go vet ./... && GOTOOLCHAIN={{_pinned-go-toolchain}} go test -race ./...

test-cov:
    cargo llvm-cov -p tests --test fast_suite --test fast_lsp --html --open

snap-refresh:
    cargo insta test --force-update-snapshots

format:
    cargo fmt

format-check:
    cargo fmt -- --check

lint:
    cargo clippy --all-targets -- -D warnings
    cargo clippy --release --all-targets -- -D warnings
    cargo clippy -p lisette --all-targets --features self-upgrade -- -D warnings

lint-satellites:
    cd playground/wasm && cargo fmt -- --check && cargo clippy --all-targets -- -D warnings
    cd editors/zed && cargo fmt -- --check && cargo clippy --all-targets -- -D warnings
    cd fuzz && cargo fmt -- --check && cargo clippy --all-targets -- -D warnings

lintfix:
    cargo clippy --fix --allow-dirty --allow-staged

run file:
    cargo run -p lisette -- {{file}}

# What the git hook runs before each commit. Clippy runs before each push, and CI also runs the release and `self-upgrade` builds.
pre-commit: format-check test-fast
    cargo test --workspace --lib --bins --locked -- --format terse

perf-flamegraph:
    cargo build --profile flamegraph -p lisette
    sudo flamegraph -o flamegraph.svg -- ./target/flamegraph/lis check tests/cli_language/project

perf-samply:
    cargo build --profile flamegraph -p lisette
    samply record ./target/flamegraph/lis check tests/cli_language/project

loc:
    git fetch origin gh-pages:gh-pages
    rm -rf target/loc-chart && mkdir -p target/loc-chart
    git archive gh-pages loc | tar -x -C target/loc-chart
    open target/loc-chart/loc/index.html

check-fuzz-targets:
    cargo check --manifest-path fuzz/Cargo.toml

fuzz-parse duration="300":
    just _libfuzzer parse {{duration}}

fuzz-infer duration="300":
    just _libfuzzer infer {{duration}}

fuzz-scan-imports duration="300":
    just _libfuzzer scan_imports {{duration}}

# Runs a libFuzzer target on the host triple (cargo-fuzz hardcodes musl as default on Linux), with a C++ compiler and C++ linker driver found automatically. Respects pre-set CXX, CC, and CARGO_TARGET_<TRIPLE>_LINKER.
_libfuzzer target duration:
    #!/usr/bin/env sh
    set -eu

    target_triple=$(rustc +nightly -vV | sed -n 's/^host: //p')
    mkdir -p "fuzz/corpus/{{target}}" "fuzz/artifacts/{{target}}"

    if [ -z "${CXX:-}" ]; then
        for cand in clang++ c++ g++; do
            if command -v "$cand" >/dev/null 2>&1; then
                CXX=$(command -v "$cand")
                break
            fi
        done
    fi
    if [ -z "${CXX:-}" ] && command -v brew >/dev/null 2>&1; then
        for prefix in "$(brew --prefix llvm 2>/dev/null || true)" "$(brew --prefix gcc 2>/dev/null || true)"; do
            if [ -n "$prefix" ] && [ -x "$prefix/bin/clang++" ]; then
                CXX="$prefix/bin/clang++"
                break
            fi
            if [ -n "$prefix" ]; then
                for cand in "$prefix"/bin/g++-*; do
                    if [ -x "$cand" ]; then
                        CXX="$cand"
                        break
                    fi
                done
            fi
            if [ -n "${CXX:-}" ]; then
                break
            fi
        done
    fi
    if [ -z "${CXX:-}" ]; then
        echo "error: no C++ compiler found for libFuzzer; install one (e.g. 'brew install gcc' or 'brew install llvm', or 'dnf install gcc-c++') or set CXX" >&2
        exit 1
    fi
    export CXX

    if [ -z "${CC:-}" ]; then
        case "$(basename "$CXX")" in
            *g++*)
                cc_cand=$(printf '%s' "$CXX" | sed 's/g++/gcc/')
                if [ -x "$cc_cand" ]; then
                    CC="$cc_cand"
                    export CC
                fi
                ;;
            *clang++)
                cc_cand=$(printf '%s' "$CXX" | sed 's/clang++/clang/')
                if [ -x "$cc_cand" ]; then
                    CC="$cc_cand"
                    export CC
                fi
                ;;
        esac
    fi

    # rustc's default linker on Linux is a C driver (cc), which does not add libstdc++; using the C++ compiler as linker driver does.
    triple_key=$(printf '%s' "$target_triple" | tr '[:lower:]-' '[:upper:]_')
    linker_var="CARGO_TARGET_${triple_key}_LINKER"
    if ! printenv "$linker_var" >/dev/null 2>&1; then
        export "$linker_var=$CXX"
    fi

    # Also expose libstdc++.so search paths (e.g. Homebrew's keg-only gcc) for any C-driver link steps.
    gcc_root=$(dirname "$(dirname "$CXX")")
    extra_lib=""
    for libdir in "$gcc_root/lib/gcc/"* "$gcc_root/lib"; do
        if [ -d "$libdir" ] && ls "$libdir"/libstdc++.so* >/dev/null 2>&1; then
            if [ -z "$extra_lib" ]; then extra_lib="$libdir"; else extra_lib="$extra_lib:$libdir"; fi
        fi
    done
    if [ -n "$extra_lib" ]; then
        LIBRARY_PATH="${extra_lib}:${LIBRARY_PATH:-}"
        export LIBRARY_PATH
    fi

    exec cargo +nightly fuzz run --target "$target_triple" --sanitizer address "{{target}}" "fuzz/corpus/{{target}}" fuzz/seed_corpus -- -max_total_time={{duration}} -rss_limit_mb=2048 -timeout=10 -dict=fuzz/lisette.dict

_supported-targets := "linux/amd64,linux/arm64,darwin/amd64,darwin/arm64,windows/amd64,windows/arm64"
_pinned-go-toolchain := "go" + `cat go-toolchain`

generate-stdlib-typedefs version targets=_supported-targets:
    cd bindgen && GOTOOLCHAIN={{_pinned-go-toolchain}} just build
    just build # make binary to run bindgen
    BINDGEN_TARGETS={{targets}} GOTOOLCHAIN={{_pinned-go-toolchain}} ./target/release/lis bindgen stdlib {{version}}
    ./target/release/lis format crates/stdlib/typedefs/
    just build # recompile compiler to embed updated typedefs
    ./target/release/lis check crates/stdlib/typedefs/
    just format

commit-stdlib-typedefs version:
    git add crates/stdlib/
    LEFTHOOK=0 git commit -m "chore: bump stdlib typedefs to v{{version}}"

_stdlib-typedef-version:
    @grep '// Lisette:' crates/stdlib/typedefs/fmt.d.lis | awk '{print $3}'

check-stdlib-drift:
    cd bindgen && GOTOOLCHAIN={{_pinned-go-toolchain}} just build
    cargo build --profile bindgen
    ./target/bindgen/lis check crates/stdlib/typedefs/
    BINDGEN_TARGETS={{_supported-targets}} GOTOOLCHAIN={{_pinned-go-toolchain}} ./target/bindgen/lis bindgen stdlib "$(just _stdlib-typedef-version)"
    ./target/bindgen/lis format crates/stdlib/typedefs/
    just format
    git diff --exit-code crates/stdlib/

# Build the playground and write output to site/public/play/ (served at lisette.run/play)
rebuild-playground:
    cd playground && npm install && npm run build:wasm && npm run build

# Prepare a Zed extension release: bump version, pin grammar to HEAD (also in the Helix config and the quickstart), write the PR body.
zed-release bump="patch":
    #!/usr/bin/env bash
    set -euo pipefail
    ext=editors/zed/extension.toml
    paths="editors/tree-sitter-lisette editors/zed/languages"
    pinned=$(awk -F'"' '/^rev = /{print $2; exit}' "$ext")
    head=$(git rev-parse HEAD)
    [ -z "$(git status --porcelain -- $paths)" ] || { echo "Commit grammar/query changes before releasing; the rev is pinned to HEAD."; exit 1; }
    git diff --quiet "$pinned" "$head" -- $paths && { echo "Nothing to release since ${pinned:0:8}."; exit 0; }

    IFS=. read -r x y z < <(awk -F'"' '/^version = /{print $2; exit}' "$ext")
    case "{{bump}}" in
      patch) new="$x.$y.$((z + 1))" ;; minor) new="$x.$((y + 1)).0" ;; major) new="$((x + 1)).0.0" ;;
      *) [[ "{{bump}}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Invalid bump: {{bump}} (use patch|minor|major|X.Y.Z)."; exit 1; }; new="{{bump}}" ;;
    esac

    perl -i -pe "s/^(version = )\"[^\"]*\"/\$1\"$new\"/" "$ext" editors/zed/Cargo.toml
    perl -i -pe "s/^(rev = )\"[^\"]*\"/\$1\"$head\"/" "$ext"
    perl -0i -pe "s/(zed_lisette\"\nversion = )\"[^\"]*\"/\$1\"$new\"/" editors/zed/Cargo.lock
    perl -i -pe "s/^(\s*rev = )\"[0-9a-f]{40}\"/\$1\"$head\"/" editors/helix/README.md site/src/content/docs/intro/quickstart.mdx

    mkdir -p target
    {
      echo "Bumps the Zed extension to $new and advances the bundled tree-sitter grammar pin."
      echo; echo "Grammar-related commits since the last rev:"; echo
      echo '```'; git log --oneline "$pinned..$head" -- $paths; echo '```'
    } > target/zed-release-body.md

    echo "Bumped to $new (rev ${head:0:8}). PR body at target/zed-release-body.md; review, commit editors/zed, editors/helix, and the quickstart, open PR (see README)."

# release.yml is autogenerated by cargo-dist; ratchet must not modify it
_ratchet cmd:
    find .github/workflows .github/actions -name '*.yml' -not -name release.yml -exec ratchet {{cmd}} {} +

ci-pin: (_ratchet "pin")

ci-update: (_ratchet "update")

ci-upgrade: (_ratchet "upgrade")

ci-lint: (_ratchet "lint")
