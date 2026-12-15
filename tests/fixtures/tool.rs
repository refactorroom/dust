use std::{env, fs::OpenOptions, io::Write};
fn main() {
    let args = env::args().skip(1).collect::<Vec<_>>().join(" ");
    let root = std::path::PathBuf::from(env::var_os("FIXTURE").unwrap());
    writeln!(
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(root.join("log"))
            .unwrap(),
        "{} {}",
        env::current_exe()
            .unwrap()
            .file_stem()
            .unwrap()
            .to_string_lossy(),
        args
    )
    .unwrap();
    assert!(!env::current_dir().unwrap().join("package.json").exists());
    if env::var("MODE").as_deref() == Ok("all") {
        let exe = env::current_exe().unwrap();
        let name = exe.file_stem().unwrap().to_str().unwrap();
        match (name, args.as_str()) {
            ("go", "env GOCACHE GOMODCACHE") => println!(
                "{}\n{}",
                root.join("go-build").display(),
                root.join("go-mod").display()
            ),
            ("yarn", "--version") => println!("4.1.0"),
            ("yarn", "config get enableGlobalCache") => println!("true"),
            ("yarn", "config get globalFolder")
            | ("pip" | "uv", "cache dir")
            | ("npm", "config get cache")
            | ("pnpm", "store path")
            | ("bun", "pm cache") => println!("{}", root.join(name).display()),
            _ => panic!("unexpected invocation"),
        }
        return;
    }
    match env::var("MODE").unwrap_or_default().as_str() {
        "pipe" => {
            let _child = std::process::Command::new(env::current_exe().unwrap())
                .env("MODE", "hang")
                .spawn()
                .unwrap();
        }
        "hang" => std::thread::sleep(std::time::Duration::from_secs(30)),
        "bad" => println!("relative\n/another"),
        "flood" => println!("{}", "a".repeat(70000)),
        "fail" => std::process::exit(1),
        _ => println!("{}", root.join("cache Ω").display()),
    }
}
