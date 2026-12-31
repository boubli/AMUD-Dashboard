mod import;

use amud_store_core::{
    catalog_dir, driver_for, dry_run_plan, load_catalog, validate_inputs, InputValues,
};
use std::env;
use std::io::{self, Write};

fn main() {
    if let Err(err) = run() {
        eprintln!("{err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        print_help();
        return Ok(());
    }
    if args[0] == "import" {
        args.remove(0);
        return import::run(&args);
    }
    if args[0] != "store" {
        return Err(
            "usage: amud-cli store <list|verify|preflight|show|dry-run|install|status|upgrade|remove>\n       amud-cli import homepage|homarr ..."
                .into(),
        );
    }
    args.remove(0);
    if args.first().map(String::as_str) == Some("preflight") {
        let report = amud_store_core::docker_preflight()?;
        println!("docker compose: {}", report.compose_version);
        println!(
            "catalog:        {} ({} app(s))",
            report.catalog_dir.display(),
            report.catalog_apps
        );
        println!("work directory: {}", report.store_dir.display());
        return Ok(());
    }
    let dir = catalog_dir();
    let catalog = load_catalog(&dir)?;
    for err in &catalog.errors {
        eprintln!("warning: skipped manifest: {err}");
    }
    let cmd = args.first().map(String::as_str).unwrap_or("list");
    match cmd {
        "verify" => {
            if !catalog.errors.is_empty() {
                return Err(format!(
                    "{} manifest(s) in {} failed validation",
                    catalog.errors.len(),
                    dir.display()
                ));
            }
            if catalog.apps.is_empty() {
                return Err(format!("no manifests found in {}", dir.display()));
            }
            println!("{} manifest(s) OK in {}", catalog.apps.len(), dir.display());
            Ok(())
        }
        "list" => {
            for app in &catalog.apps {
                println!(
                    "{}\t{}\t{}\t{}",
                    app.id,
                    app.version,
                    app.category,
                    app.targets.join(",")
                );
            }
            Ok(())
        }
        "show" => {
            let id = args.get(1).ok_or("usage: amud-cli store show <id>")?;
            let app = catalog.get(id).ok_or_else(|| format!("unknown app {id}"))?;
            println!("{} ({})", app.name, app.version);
            println!("{}", app.description);
            println!("targets: {}", app.targets.join(", "));
            for input in &app.inputs {
                println!(
                    "  {} [{}] default={}",
                    input.id,
                    input.input_type,
                    input.default.clone().unwrap_or_default()
                );
            }
            Ok(())
        }
        "dry-run" | "install" | "upgrade" => {
            let id = args.get(1).ok_or("missing app id")?.clone();
            let driver = flag_value(&args, "--driver").unwrap_or_else(|| "docker".into());
            let app = catalog
                .get(&id)
                .ok_or_else(|| format!("unknown app {id}"))?
                .clone();
            let mut inputs = parse_sets(&args);
            if cmd != "dry-run" {
                inputs = prompt_inputs(&app, inputs)?;
            } else {
                inputs = fill_defaults(&app, inputs);
            }
            let inputs = validate_inputs(&app, &inputs)?;
            if cmd == "dry-run" {
                let plan = dry_run_plan(&app, &driver, &inputs)?;
                amud_store_core::check_host_ports(&app, &inputs)?;
                println!("{}", serde_json::to_string_pretty(&plan).unwrap());
                return Ok(());
            }
            let plan = dry_run_plan(&app, &driver, &inputs)?;
            println!("Dry-run preview:");
            for command in &plan.commands {
                println!("  {command}");
            }
            if driver == "docker" {
                amud_store_core::docker_preflight()?;
            }
            amud_store_core::check_host_ports(&app, &inputs)?;
            if !confirm("Proceed with install? [y/N] ")? {
                return Err("cancelled".into());
            }
            let driver = driver_for(&driver)?;
            if cmd == "upgrade" {
                driver.upgrade(&app, &inputs, &mut |line| println!("{line}"))
            } else {
                driver.install(&app, &inputs, &mut |line| println!("{line}"))?;
                record_cli_install(&app.id, &inputs)?;
                Ok(())
            }
        }
        "status" | "remove" => {
            let id = args.get(1).ok_or("missing app id")?;
            let driver_name = flag_value(&args, "--driver").unwrap_or_else(|| "docker".into());
            let app = catalog.get(id).ok_or_else(|| format!("unknown app {id}"))?;
            let driver = driver_for(&driver_name)?;
            if cmd == "status" {
                let status = driver.status(app, &mut |line| println!("{line}"))?;
                println!("{}: {}", status.state, status.detail);
                Ok(())
            } else {
                let delete_volumes = args.iter().any(|a| a == "--delete-volumes");
                if delete_volumes && !confirm("Delete this app's data volumes? [y/N] ")? {
                    return Err("cancelled".into());
                }
                driver.remove(app, delete_volumes, &mut |line| println!("{line}"))
            }
        }
        other => Err(format!("unknown store command {other}")),
    }
}

fn print_help() {
    println!(
        "amud-cli store list
amud-cli store verify
amud-cli store preflight
amud-cli store show <id>
amud-cli store dry-run <id> --driver docker [--set key=value]
amud-cli store install <id> --driver docker [--default|--advanced]
amud-cli store status|upgrade|remove <id> --driver docker
amud-cli store remove <id> --driver docker --delete-volumes
amud-cli import homepage --services <file> [--widgets <file>] [--db <amud.db>]
amud-cli import homarr --file <export.json> [--db <amud.db>]"
    );
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].clone())
}

fn parse_sets(args: &[String]) -> InputValues {
    let mut inputs = InputValues::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--set" || args[i] == "--set-file" {
            if let Some(pair) = args.get(i + 1) {
                if let Some((k, v)) = pair.split_once('=') {
                    let value = if args[i] == "--set-file" {
                        std::fs::read_to_string(v)
                            .unwrap_or_default()
                            .trim_end()
                            .to_string()
                    } else {
                        if k.contains("password") {
                            eprintln!("warning: --set {k}=... is visible in the process list; prefer --set-file {k}=<path>");
                        }
                        v.to_string()
                    };
                    inputs.insert(k.to_string(), value);
                }
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    inputs
}

fn fill_defaults(manifest: &amud_store_core::Manifest, mut inputs: InputValues) -> InputValues {
    for spec in &manifest.inputs {
        if !inputs.contains_key(&spec.id) {
            if let Some(default) = &spec.default {
                inputs.insert(spec.id.clone(), default.clone());
            }
        }
    }
    inputs
}

fn prompt_inputs(
    manifest: &amud_store_core::Manifest,
    mut inputs: InputValues,
) -> Result<InputValues, String> {
    let advanced = env::args().any(|a| a == "--advanced");
    let use_defaults = env::args().any(|a| a == "--default") || !advanced;
    println!(
        "{} install for {}",
        if advanced { "Advanced" } else { "Default" },
        manifest.name
    );
    for spec in &manifest.inputs {
        if inputs.contains_key(&spec.id) {
            continue;
        }
        if use_defaults && !spec.required {
            if let Some(default) = &spec.default {
                inputs.insert(spec.id.clone(), default.clone());
                continue;
            }
        }
        if use_defaults && spec.default.is_some() && !spec.advanced {
            inputs.insert(spec.id.clone(), spec.default.clone().unwrap());
            continue;
        }
        if spec.advanced && !advanced {
            if let Some(default) = &spec.default {
                inputs.insert(spec.id.clone(), default.clone());
            }
            continue;
        }
        let default = spec.default.clone().unwrap_or_default();
        let prompt = if default.is_empty() {
            format!("{}: ", spec.label)
        } else {
            format!("{} [{}]: ", spec.label, default)
        };
        let value = if spec.input_type == "password" {
            read_secret(&prompt)?
        } else {
            read_line(&prompt)?
        };
        let value = if value.trim().is_empty() {
            default
        } else {
            value
        };
        inputs.insert(spec.id.clone(), value);
    }
    Ok(inputs)
}

fn record_cli_install(app_id: &str, inputs: &InputValues) -> Result<(), String> {
    let dir = amud_store_core::store_dir().join(app_id);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("cli-install.json");
    let public: Vec<&String> = inputs.keys().collect();
    let body = serde_json::json!({
        "app_id": app_id,
        "source": "amud-cli",
        "input_keys": public,
    });
    std::fs::write(&path, serde_json::to_vec_pretty(&body).unwrap()).map_err(|e| e.to_string())?;
    println!(
        "recorded CLI install at {}. The dashboard Installed tab does not see CLI installs until the app is adopted.",
        path.display()
    );
    Ok(())
}

fn read_secret(prompt: &str) -> Result<String, String> {
    print!("{prompt}");
    io::stdout().flush().ok();
    rpassword::read_password().map_err(|e| e.to_string())
}

fn read_line(prompt: &str) -> Result<String, String> {
    print!("{prompt}");
    io::stdout().flush().ok();
    let mut buf = String::new();
    io::stdin().read_line(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf.trim_end().to_string())
}

fn confirm(prompt: &str) -> Result<bool, String> {
    let answer = read_line(prompt)?;
    Ok(matches!(answer.to_ascii_lowercase().as_str(), "y" | "yes"))
}
