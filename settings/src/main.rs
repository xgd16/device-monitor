//! `device-monitor-config`：读写 settings 表的小工具。
//!
//! 主要给启动器用（面板拉起前读取有效旋转），也可以手工查看/修改设置：
//!   device-monitor-config effective-rotation
//!   device-monitor-config get display.rotation
//!   device-monitor-config set power.suspend_on_screen_off 1
//!   device-monitor-config list

use device_monitor_settings as settings;

fn usage() {
    eprintln!("用法: device-monitor-config <effective-rotation|get KEY|set KEY VALUE|list>");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        usage();
        std::process::exit(2);
    };

    let store = match settings::Settings::open_default() {
        Ok(store) => store,
        Err(e) => {
            eprintln!("device-monitor-config: {e}");
            std::process::exit(1);
        }
    };

    match cmd {
        "effective-rotation" => println!("{}", store.effective_rotation()),
        "get" => {
            let Some(key) = args.get(1) else {
                usage();
                std::process::exit(2);
            };
            match store.get(key) {
                Some(value) => println!("{value}"),
                None => std::process::exit(1),
            }
        }
        "set" => {
            let (Some(key), Some(value)) = (args.get(1), args.get(2)) else {
                usage();
                std::process::exit(2);
            };
            if let Err(e) = store.set(key, value) {
                eprintln!("device-monitor-config: {e}");
                std::process::exit(1);
            }
        }
        "list" => match store.all() {
            Ok(items) => {
                for (key, value) in items {
                    println!("{key}={value}");
                }
            }
            Err(e) => {
                eprintln!("device-monitor-config: {e}");
                std::process::exit(1);
            }
        },
        _ => {
            usage();
            std::process::exit(2);
        }
    }
}
