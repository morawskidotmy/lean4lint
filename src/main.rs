//! lean4lint — an extremely fast Lean 4 linter, formatter, and minifier.
//!
//! ruff-style single binary:
//!   lean4lint check [PATHS]...            lint (unused decls/imports, style)
//!   lean4lint check --fix                 autofix safe diagnostics
//!   lean4lint check --fix --strip-unused  also delete never-referenced decls
//!   lean4lint fmt [PATHS]...              conservative whitespace formatter
//!   lean4lint min [PATHS]...              minify (strip comments/blank lines)

// jemalloc global allocator (non-Windows): bounds memory growth on large
// lint runs; freed pages return to the OS eagerly. See Cargo.toml.
#[cfg(not(target_env = "msvc"))]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

mod ast;
mod fix;
mod fmt;
mod lint;
mod minify;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use rayon::prelude::*;
use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(
    name = "lean4lint",
    version,
    about = "An extremely fast Lean 4 linter, formatter, and minifier"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    /// Maximum line length for E501.
    #[arg(long, default_value_t = 100, global = true)]
    line_length: usize,
}

#[derive(Subcommand)]
enum Command {
    /// Lint files for unused declarations/imports and style issues.
    Check {
        /// Files or directories to check.
        paths: Vec<PathBuf>,
        /// Apply safe fixes in place.
        #[arg(long)]
        fix: bool,
        /// Flag every unreferenced declaration (not just private ones)
        /// and delete them with --fix.
        #[arg(long)]
        strip_unused: bool,
    },
    /// Conservative whitespace formatter.
    Fmt {
        paths: Vec<PathBuf>,
        /// Check only; exit 1 if files would change.
        #[arg(long)]
        check: bool,
    },
    /// Minify: strip comments and blank lines.
    Min {
        paths: Vec<PathBuf>,
        /// Level: comments | blank | all.
        #[arg(long, default_value = "blank")]
        level: String,
        /// Delete never-referenced declarations before minifying.
        #[arg(long)]
        strip_unused: bool,
        /// Write output next to input as `*.min.lean` instead of stdout.
        #[arg(long)]
        in_place: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Check {
            paths,
            fix,
            strip_unused,
        } => run_check(&paths, fix, strip_unused, cli.line_length),
        Command::Fmt { paths, check } => run_fmt(&paths, check),
        Command::Min {
            paths,
            level,
            strip_unused,
            in_place,
        } => run_min(&paths, &level, strip_unused, in_place),
    }
}

/// Gather `*.lean` files from paths (recursing into directories).
fn gather(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for p in paths {
        if p.is_dir() {
            for entry in gather_dir(p)? {
                if entry.extension().and_then(|e| e.to_str()) == Some("lean") {
                    files.push(entry);
                }
            }
        } else if p.extension().and_then(|e| e.to_str()) == Some("lean") {
            files.push(p.clone());
        } else {
            bail!("not a .lean file or directory: {}", p.display());
        }
    }
    if files.is_empty() {
        bail!("no .lean files found in the given paths");
    }
    files.sort();
    files.dedup();
    Ok(files)
}

fn gather_dir(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).with_context(|| format!("reading {}", d.display()))? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push(path);
            }
        }
    }
    Ok(out)
}

fn read_files(paths: &[PathBuf]) -> Result<Vec<(String, String)>> {
    paths
        .iter()
        .map(|p| {
            let src =
                std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
            Ok((p.display().to_string(), src))
        })
        .collect()
}

fn run_check(paths: &[PathBuf], fix: bool, strip_unused: bool, line_length: usize) -> Result<()> {
    let file_paths = gather(paths)?;
    let files = read_files(&file_paths)?;

    // File-level diagnostics in parallel (parse errors, whitespace,
    // file-local import heuristic).
    let file_diags: Vec<Vec<lint::Diagnostic>> = files
        .par_iter()
        .map(|(path, src)| lint::lint_file(path, src, line_length))
        .collect();

    // Project-wide analysis (unused declarations, cross-file imports).
    // Always runs — even for one file — but whether public unreferenced
    // decls are flagged depends on `strip_unused` (aggressive mode).
    let project = lint::project_analysis(&files, strip_unused);
    let mut all: Vec<lint::Diagnostic> = file_diags.into_iter().flatten().collect();
    // Project import resolution supersedes the file-local heuristic
    // (lint_file's F401s are re-derived by project_analysis).
    all.retain(|d| d.code != "F401");
    all.extend(project.into_iter().map(|(_, d)| d));
    all.sort_by(|a, b| (&a.file, a.line, a.column).cmp(&(&b.file, b.line, b.column)));

    // Report. In --fix mode with actual changes, only the final-state
    // report is printed (ruff semantics); the pre-fix report prints
    // otherwise.
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let report_pre = !fix;
    if report_pre {
        for d in &all {
            writeln!(out, "{d}")?;
        }
        write!(
            out,
            "\nFound {} diagnostic{}\n",
            all.len(),
            if all.len() == 1 { "" } else { "s" }
        )?;
    }

    if fix {
        // Removing a declaration can orphan the declarations it was the
        // last referencer of; iterate to a fixed point (bounded).
        let mut current = files.clone();
        // The orphan cascade on large real corpora (mathlib) is deep:
        // measured convergence on Mathlib/Order takes ~14 rounds.
        for _round in 0..32 {
            let round_unused = lint::project_analysis(&current, strip_unused);
            let round_ws: Vec<Vec<lint::Diagnostic>> = current
                .par_iter()
                .map(|(path, src)| {
                    // Only whitespace/parse diags on the current text.
                    lint::lint_file_ws(path, src, line_length)
                })
                .collect();
            let mut round_all: Vec<lint::Diagnostic> =
                round_ws.into_iter().flatten().collect();
            round_all.retain(|d| d.code != "F401");
            round_all.extend(round_unused.into_iter().map(|(_, d)| d));
            round_all
                .sort_by(|a, b| (&a.file, a.line, a.column).cmp(&(&b.file, b.line, b.column)));

            let mut changed_any = false;
            let mut next = Vec::with_capacity(current.len());
            for (path, src) in &current {
                // Order matters: strip declarations FIRST, while the
                // diagnostics' line/byte coordinates still match this
                // exact text; whitespace fixes (which shift lines) run
                // after, on the stripped text.
                //
                // No strip_unused gate here: without --strip-unused the
                // only U001/U002 diagnostics that exist are already
                // conservative (private decls, script-file decls), so
                // removing them is safe in plain --fix too (ruff
                // semantics: --fix applies every fixable diagnostic).
                let mut new_src = src.clone();
                if let Some(stripped) = fix::remove_flagged_decls(path, &new_src, &round_all) {
                    new_src = stripped;
                }
                new_src = fix::apply_fixes(path, &new_src, &round_all);
                changed_any |= new_src != *src;
                next.push((path.clone(), new_src));
            }
            current = next;
            if !changed_any {
                break;
            }
        }
        let mut changed_files = 0;
        for (path, src) in &current {
            let orig = files.iter().find(|(p, _)| p == path).map(|(_, s)| s);
            if let Some(orig) = orig {
                if src != orig {
                    std::fs::write(path, src).with_context(|| format!("writing {}", path))?;
                    eprintln!("Fixed {}", path);
                    changed_files += 1;
                }
            }
        }
        // Nothing changed → nothing was fixable; the pre-fix report is
        // the final state. Print it now and exit with the same code as
        // the no-fix path.
        if changed_files == 0 {
            for d in &all {
                writeln!(out, "{d}")?;
            }
            write!(
                out,
                "\nFound {} diagnostic{}\n",
                all.len(),
                if all.len() == 1 { "" } else { "s" }
            )?;
            if !all.is_empty() {
                std::process::exit(1);
            }
            return Ok(());
        }
        let final_ws: Vec<Vec<lint::Diagnostic>> = current
            .par_iter()
            .map(|(path, src)| lint::lint_file_ws(path, src, line_length))
            .collect();
        let final_unused = lint::project_analysis(&current, strip_unused);
        let mut final_all: Vec<lint::Diagnostic> =
            final_ws.into_iter().flatten().collect();
        final_all.retain(|d| d.code != "F401");
        final_all.extend(final_unused.into_iter().map(|(_, d)| d));
        final_all
            .sort_by(|a, b| (&a.file, a.line, a.column).cmp(&(&b.file, b.line, b.column)));
        writeln!(out)?;
        for d in &final_all {
            writeln!(out, "{d}")?;
        }
        write!(
            out,
            "\nFound {} diagnostic{}; fixed {}; {} remaining\n",
            all.len(),
            if all.len() == 1 { "" } else { "s" },
            all.len().saturating_sub(final_all.len()),
            final_all.len(),
        )?;
        if !final_all.is_empty() {
            std::process::exit(1);
        }
    }

    if !all.is_empty() && !fix {
        std::process::exit(1);
    }
    Ok(())
}

fn run_fmt(paths: &[PathBuf], check_only: bool) -> Result<()> {
    let file_paths = gather(paths)?;
    let mut changed = 0usize;
    for p in &file_paths {
        let src = std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
        let formatted = fmt::format_source(&src);
        if formatted != src {
            changed += 1;
            if check_only {
                eprintln!("Would reformat: {}", p.display());
            } else {
                std::fs::write(p, &formatted)
                    .with_context(|| format!("writing {}", p.display()))?;
                eprintln!("Reformatted: {}", p.display());
            }
        }
    }
    if check_only && changed > 0 {
        eprintln!("{changed} file(s) would be reformatted");
        std::process::exit(1);
    }
    Ok(())
}

fn run_min(paths: &[PathBuf], level: &str, strip_unused: bool, in_place: bool) -> Result<()> {
    if !matches!(level, "comments" | "blank" | "all") {
        bail!("--level must be one of: comments, blank, all");
    }
    let file_paths = gather(paths)?;
    let files = read_files(&file_paths)?;

    // Optionally delete unused declarations first: compute project
    // analysis aggressively, then delete exactly the flagged decls.
    // Iterated to a fixed point (bounded): removing a decl can orphan
    // the decls it was the last referencer of.
    let stripped: Vec<(String, String)> = if strip_unused {
        let mut current = files.clone();
        for _round in 0..32 {
            let unused = lint::project_analysis(&current, true);
            let mut by_file: HashMap<&str, Vec<&lint::Diagnostic>> = HashMap::new();
            for (_i, d) in &unused {
                by_file.entry(d.file.as_str()).or_default().push(d);
            }
            let mut changed_any = false;
            let mut next = Vec::with_capacity(current.len());
            for (path, src) in &current {
                let new_src = match by_file.get(path.as_str()) {
                    Some(diags) => {
                        let owned: Vec<lint::Diagnostic> =
                            diags.iter().map(|d| (*d).clone()).collect();
                        fix::remove_flagged_decls(path, src, &owned)
                            .unwrap_or_else(|| src.clone())
                    }
                    None => src.clone(),
                };
                changed_any |= new_src != *src;
                next.push((path.clone(), new_src));
            }
            current = next;
            if !changed_any {
                break;
            }
        }
        current
    } else {
        files.clone()
    };

    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for (path, src) in &stripped {
        let min = minify::minify(src, level);
        if in_place {
            let p = Path::new(path);
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("out");
            let parent = p.parent().unwrap_or(Path::new("."));
            let dest = parent.join(format!("{stem}.min.lean"));
            std::fs::write(&dest, &min).with_context(|| format!("writing {}", dest.display()))?;
            eprintln!("Wrote {}", dest.display());
        } else {
            if stripped.len() > 1 {
                writeln!(out, "--!file: {path}")?;
            }
            out.write_all(min.as_bytes())?;
        }
    }
    Ok(())
}
