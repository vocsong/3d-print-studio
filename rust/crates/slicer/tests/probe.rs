//! A program that tries to get out of the sandbox. It's small, so it needs nothing that isn't there.

use std::{env, ffi::OsString, process::ExitCode};

fn main() -> ExitCode {
    let mut arguments = env::args_os().skip(1);
    let first = arguments.next().expect("something to do");
    probe(&first.to_string_lossy(), arguments.collect())
}

#[cfg(not(windows))]
fn probe(_: &str, _: Vec<OsString>) -> ExitCode {
    ExitCode::FAILURE
}

#[cfg(windows)]
fn probe(what: &str, rest: Vec<OsString>) -> ExitCode {
    use std::{
        fs,
        io::Write as _,
        net::{SocketAddr, TcpStream, UdpSocket},
        path::PathBuf,
        process::Command,
        thread,
        time::{Duration, Instant},
    };

    match what {
        // Everything it shouldn't be able to do, and one thing that it should.
        "look" => {
            let [port, ear, secret, elsewhere] = &rest[..] else {
                return ExitCode::FAILURE;
            };
            let address = |port: &OsString| {
                let port: u16 = port.to_string_lossy().parse().unwrap();
                SocketAddr::from(([127, 0, 0, 1], port))
            };
            let (address, ear) = (address(port), address(ear));
            let connects = TcpStream::connect_timeout(&address, Duration::from_secs(3)).is_ok();
            // Windows may say that this worked, although it goes nowhere. The test listens.
            let _ =
                UdpSocket::bind(("127.0.0.1", 0)).and_then(|socket| socket.send_to(b"hello", ear));
            let system = env::var_os("SystemRoot").unwrap();
            let shell = PathBuf::from(system).join("System32").join("cmd.exe");
            let starts = Command::new(shell).args(["/C", "exit"]).status().is_ok();
            let names: Vec<_> = env::vars_os()
                .map(|(name, _)| name.to_string_lossy().into_owned())
                .collect();
            let seen = [
                format!("connects {connects}"),
                format!("reads {}", fs::read(secret).is_ok()),
                format!(
                    "lists {}",
                    fs::read_dir(PathBuf::from(secret).parent().unwrap()).is_ok()
                ),
                format!("writes {}", fs::write(elsewhere, "x").is_ok()),
                format!("starts {starts}"),
                format!("works {}", fs::write("here.txt", "x").is_ok()),
                format!("knows {}", names.join(" ")),
            ];
            println!("{}", seen.join("\n"));
            eprintln!("and that's it");
            ExitCode::from(7)
        }
        "wait" => {
            let started = Instant::now();
            let mut beats = fs::File::create("beats.txt").unwrap();
            while started.elapsed() < Duration::from_secs(60) {
                beats.write_all(b".").unwrap();
                thread::sleep(Duration::from_millis(20));
            }
            ExitCode::SUCCESS
        }
        "talk" => loop {
            println!("{}", "talk ".repeat(200));
        },
        "eat" => {
            let mut eaten: Vec<Vec<u8>> = Vec::new();
            for _ in 0..64 {
                let mut bite = Vec::new();
                if bite.try_reserve_exact(16 * 1024 * 1024).is_err() {
                    break;
                }
                bite.resize(16 * 1024 * 1024, 1);
                eaten.push(bite);
            }
            println!("{}", eaten.len());
            ExitCode::SUCCESS
        }
        "window" => {
            show_window();
            ExitCode::SUCCESS
        }
        _ => ExitCode::FAILURE,
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn show_window() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_OK, MessageBoxW};

    let text: Vec<u16> = "A test. It closes by itself.\0".encode_utf16().collect();
    // SAFETY: the text is zero-terminated and outlives the call.
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), text.as_ptr(), MB_OK) };
}
