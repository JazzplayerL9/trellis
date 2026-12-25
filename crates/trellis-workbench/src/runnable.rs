//! Files that a build or another program runs by itself, so that creating one asks first.
//!
//! Creating files is free in a workshop chat, because a new file does nothing until somebody
//! uses it. That is not true of `build.rs`, `conftest.py` or `package.json`: the next `cargo
//! build`, `pytest` or `npm install` in the folder, or an editor that looks at it, runs what is
//! in them with all the user's rights. The card for those shows the first lines.
//!
//! By name, in any folder and any capitals, and generous: a card too many costs a press. It
//! covers files that name programs to run or code to load, and files that decide what is
//! downloaded and then run (lock files). It is not complete and cannot be. Left out on purpose:
//! * ordinary source files, also `main.rs` or `index.js`, which run when the user runs the
//!   project;
//! * a Python file that shadows a standard module (`json.py`): any name can shadow something.
//!   It is loaded by the next Python script started in that folder.
//!
//! No file is created with the executable bit ([`crate::confined`]).

/// Whole names.
const NAMES: &[&str] = &[
    // Rust
    "build.rs",
    "cargo.toml",
    "cargo.lock",
    "rust-toolchain",
    "rust-toolchain.toml",
    // Make and its relatives
    "makefile",
    "gnumakefile",
    "bsdmakefile",
    "kbuild",
    "justfile",
    "cmakelists.txt",
    "cmakepresets.json",
    "cmakeuserpresets.json",
    "meson.build",
    "meson.options",
    "meson_options.txt",
    "sconstruct",
    "sconscript",
    "wscript",
    "configure",
    "configure.ac",
    "configure.in",
    "build",
    "build.bazel",
    "workspace",
    "workspace.bazel",
    "module.bazel",
    "tiltfile",
    "earthfile",
    "taskfile",
    "magefile.go",
    "go.mod",
    "go.work",
    "build.zig",
    "build.zig.zon",
    // Python
    "conftest.py",
    "sitecustomize.py",
    "usercustomize.py",
    "setup.py",
    "setup.cfg",
    "pyproject.toml",
    "noxfile.py",
    "tox.ini",
    "pytest.ini",
    "pytest.toml",
    "fabfile.py",
    "dodo.py",
    "tasks.py",
    "manage.py",
    "snakefile",
    "__init__.py",
    "__main__.py",
    "conf.py",
    "pipfile",
    "pipfile.lock",
    "poetry.lock",
    "uv.lock",
    "uv.toml",
    // JavaScript
    "package.json",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "pnpm-workspace.yaml",
    "bun.lock",
    "bunfig.toml",
    "deno.json",
    "deno.jsonc",
    "nx.json",
    "turbo.json",
    "binding.gyp",
    // Others
    "rakefile",
    "gemfile",
    "gemfile.lock",
    "guardfile",
    "podfile",
    "fastfile",
    "brewfile",
    "vagrantfile",
    "jenkinsfile",
    "procfile",
    "dockerfile",
    "containerfile",
    "gradlew",
    "gradle.properties",
    "gradle-wrapper.properties",
    "mvnw",
    "pom.xml",
    "build.xml",
    "build.sbt",
    "build.sc",
    "dune",
    "dune-project",
    "setup.hs",
    "stack.yaml",
    "mix.exs",
    "rebar.config",
    "package.swift",
    "composer.json",
    "pkgbuild",
    "devcontainer.json",
    "crontab",
    "autorun.inf",
    "startup.m",
];

/// Names that take any ending after a dot: `docker-compose.yml`, `Dockerfile.dev`.
const STEMS: &[&str] = &[
    "makefile",
    "dockerfile",
    "containerfile",
    "docker-compose",
    "compose",
    "taskfile",
    "gulpfile",
    "gruntfile",
    "jakefile",
    "rakefile",
    "lefthook",
    "mkdocs",
];

/// Endings, also ones with a dot in them.
const ENDINGS: &[&str] = &[
    "mk",
    "mak",
    "just",
    "cmake",
    "ninja",
    "bzl",
    "m4",
    "am",
    "gyp",
    "gypi",
    "pth",
    "rake",
    "gemspec",
    "podspec",
    "gradle",
    "gradle.kts",
    "sbt",
    "csproj",
    "fsproj",
    "vbproj",
    "vcxproj",
    "props",
    "targets",
    "cabal",
    "opam",
    "nix",
    "tf",
    "tf.json",
    "desktop",
    "service",
    "socket",
    "timer",
    "path",
    "mount",
    "automount",
    "rules",
    "code-workspace",
    "sublime-project",
    "dockerfile",
];

/// What JavaScript files end in.
const SCRIPTS: &[&str] = &["js", "ts", "mjs", "cjs", "mts", "cts", "jsx", "tsx"];

/// Whether programs run a file called `name` by themselves, or load what it names.
#[must_use]
pub fn runs_by_itself(name: &str) -> bool {
    let lower = name.to_lowercase();
    let ends = |ending: &str| {
        lower
            .strip_suffix(ending)
            .is_some_and(|before| before.ends_with('.'))
    };
    // vite.config.ts, karma.conf.js, vitest.workspace.ts
    let configures = |script: &str| {
        lower
            .strip_suffix(script)
            .and_then(|before| before.strip_suffix('.'))
            .and_then(|before| before.rsplit_once('.'))
            .is_some_and(|(_, kind)| matches!(kind, "config" | "conf" | "workspace"))
    };
    let stem = lower.split('.').next().unwrap_or_default();
    NAMES.contains(&lower.as_str())
        || STEMS.contains(&stem)
        || lower.starts_with("docker-compose")
        || ENDINGS.iter().any(|ending| ends(ending))
        || SCRIPTS.iter().any(|script| configures(script))
        || lower.ends_with("-gdb.py")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_that_run_by_themselves_are_known_in_any_case() {
        for name in [
            "build.rs",
            "Cargo.toml",
            "rust-toolchain",
            "rust-toolchain.toml",
            "Makefile",
            "makefile",
            "GNUmakefile",
            "MAKEFILE.am",
            "rules.mk",
            "justfile",
            "CMakeLists.txt",
            "cmakelists.TXT",
            "FindFoo.cmake",
            "meson.build",
            "conftest.py",
            "sitecustomize.py",
            "usercustomize.py",
            "setup.py",
            "setup.cfg",
            "pyproject.toml",
            "noxfile.py",
            "__init__.py",
            "__main__.py",
            "tasks.py",
            "manage.py",
            "Snakefile",
            "package.json",
            "vite.config.js",
            "vite.config.ts",
            "eslint.config.mjs",
            "a.config.cjs",
            "karma.conf.js",
            "Gulpfile.babel.js",
            "Dockerfile",
            "dockerfile.dev",
            "docker-compose.override.yml",
            "x.pth",
            "lamp.desktop",
            "lamp.service",
            "build.gradle.kts",
            "flake.nix",
            "PKGBUILD",
            "lamp-gdb.py",
        ] {
            assert!(runs_by_itself(name), "{name}");
        }
    }

    #[test]
    fn ordinary_files_stay_free() {
        for name in [
            "main.rs",
            "builder.rs",
            "build.rs.md",
            "lamp.py",
            "json.py",
            "run.sh",
            "index.js",
            "config.js",
            "app.ts",
            "notes.md",
            "data.json",
            "settings.toml",
            "page.html",
            "service.rs",
            "part.step",
            "pth",
            "desktop",
            "",
        ] {
            assert!(!runs_by_itself(name), "{name}");
        }
    }
}
