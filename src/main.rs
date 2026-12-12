use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, String>;
const REPORT: u8 = 8;
const HANDSHAKE: u8 = 1;
const ONLINE: u8 = 3;
const BATTERY: u8 = 4;

#[derive(Debug, PartialEq)]
struct Battery {
    percent: u8,
    charging: bool,
    millivolts: u16,
}

fn packet(command: u8, nonce: Option<[u8; 4]>) -> [u8; 17] {
    let mut bytes = [0u8; 17];
    bytes[0] = REPORT;
    bytes[1] = command;
    if let Some(nonce) = nonce {
        bytes[5] = 8;
        bytes[6..10].copy_from_slice(&nonce);
    }
    bytes[16] = 0x55u8.wrapping_sub(bytes[..16].iter().fold(0u8, |a, b| a.wrapping_add(*b)));
    bytes
}

fn battery_reply(bytes: &[u8]) -> Result<Battery> {
    if bytes.len() != 17 || bytes[0] != REPORT || bytes[1] != BATTERY {
        return Err("Некорректный ответ батареи".into());
    }
    if bytes[6] > 100 || bytes[7] > 1 {
        return Err("Мышь вернула недопустимый уровень или статус заряда".into());
    }
    Ok(Battery {
        percent: bytes[6],
        charging: bytes[7] == 1,
        millivolts: u16::from_be_bytes([bytes[8], bytes[9]]),
    })
}

// Match the vendor output collection observed on this receiver, not the mouse
// motion/keyboard endpoints. hidraw writes keep the kernel drivers attached.
fn supported_descriptor(descriptor: &[u8]) -> bool {
    descriptor.windows(3).any(|w| w == [0x06, 0x02, 0xff])
        && descriptor.windows(2).any(|w| w == [0x85, REPORT])
        && descriptor.windows(2).any(|w| w == [0x95, 0x10])
        && descriptor.windows(2).any(|w| w == [0x91, 0x00])
}

fn supported_id(uevent: &str) -> bool {
    let id = uevent.lines().find_map(|s| s.strip_prefix("HID_ID="));
    matches!(
        id,
        Some("0003:00003554:0000F50D" | "0003:00003554:0000F50F")
    )
}

fn discover(root: &Path, diagnose: bool) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut matched = false;
    for entry in fs::read_dir(root).map_err(|error| format!("{}: {error}", root.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let base = entry.path().join("device");
        let uevent = fs::read_to_string(base.join("uevent")).unwrap_or_default();
        // Most HID devices are unrelated. Do not open their descriptors.
        if !supported_id(&uevent) {
            continue;
        }
        matched = true;
        let path = Path::new("/dev").join(entry.file_name());
        match fs::read(base.join("report_descriptor")) {
            Ok(descriptor) if supported_descriptor(&descriptor) => found.push(path),
            Ok(_) if diagnose => eprintln!("{}: другой HID-интерфейс", path.display()),
            Err(error) if diagnose => eprintln!("{}: дескриптор: {error}", path.display()),
            _ => {}
        }
    }
    if found.is_empty() {
        return Err(if matched {
            "Устройство LAMZU найдено, но интерфейс батареи недоступен".into()
        } else {
            "Устройство LAMZU 3554:f50d/f50f не найдено".into()
        });
    }
    found.sort();
    Ok(found)
}

trait Transport {
    fn exchange(&mut self, request: [u8; 17]) -> Result<Option<Vec<u8>>>;
}

struct Hid(File);
impl Transport for Hid {
    fn exchange(&mut self, request: [u8; 17]) -> Result<Option<Vec<u8>>> {
        let written = self
            .0
            .write(&request)
            .map_err(|e| format!("USB write: {e}"))?;
        if written != request.len() {
            return Err("Неполная запись USB-запроса".into());
        }
        read_response(&mut self.0, request[1])
    }
}

fn read_response(file: &mut File, command: u8) -> Result<Option<Vec<u8>>> {
    let deadline = Instant::now() + Duration::from_millis(1000);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        let mut pollfd = libc::pollfd {
            fd: file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one initialized pollfd, valid fd owned by self, bounded timeout.
        let ready = unsafe { libc::poll(&mut pollfd, 1, remaining.as_millis().max(1) as i32) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.to_string());
        }
        if ready == 0 {
            return Ok(None);
        }
        if pollfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            return Err("USB-устройство отключено".into());
        }
        let mut bytes = [0u8; 64];
        match file.read(&mut bytes) {
            Ok(0) => return Err("USB-устройство закрыло соединение".into()),
            Ok(n) if n >= 2 && bytes[0] == REPORT && bytes[1] == command => {
                if n != 17 {
                    return Err(format!("Неверная длина ответа: {n}"));
                }
                return Ok(Some(bytes[..n].to_vec()));
            }
            Ok(_) => continue, // Other HID reports are unrelated to our query.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

fn query(transport: &mut impl Transport, nonce: [u8; 4]) -> Result<Option<Battery>> {
    // Some firmware does not acknowledge the handshake; still check online.
    transport.exchange(packet(HANDSHAKE, Some(nonce)))?;
    let online = transport
        .exchange(packet(ONLINE, None))?
        .ok_or("Ресивер не ответил. Разбуди мышь и повтори запрос")?;
    if online.len() != 17 || online[0] != REPORT || online[1] != ONLINE || online[6] > 1 {
        return Err("Некорректный ответ доступности мыши".into());
    }
    if online[6] == 0 {
        return Ok(None);
    }
    let reply = transport
        .exchange(packet(BATTERY, None))?
        .ok_or("Мышь не ответила на запрос заряда")?;
    battery_reply(&reply).map(Some)
}

fn read_device(path: &Path) -> Result<Option<Battery>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| match error.kind() {
            io::ErrorKind::PermissionDenied => {
                format!("{error}. Проверь правило udev и переподключи ресивер")
            }
            io::ErrorKind::NotFound => format!("{error}. Проверь подключение ресивера"),
            _ => error.to_string(),
        })?;
    // SAFETY: valid fd; lock is released automatically when the file closes.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let error = io::Error::last_os_error();
        return Err(if error.kind() == io::ErrorKind::WouldBlock {
            "Мышь уже опрашивается другим экземпляром mouse-charge".into()
        } else {
            format!("Не удалось заблокировать устройство: {error}")
        });
    }
    let mut nonce = [0u8; 4];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut nonce))
        .map_err(|e| e.to_string())?;
    query(&mut Hid(file), nonce)
}

fn describe(battery: Option<&Battery>, detail: &str) -> String {
    match battery {
        Some(reading) => format!(
            "LAMZU Maya: {}%\n{}\nНапряжение: {} мВ",
            reading.percent,
            if reading.charging {
                "Заряжается"
            } else {
                "Работает от батареи"
            },
            reading.millivolts
        ),
        None => format!("LAMZU Maya\n{detail}"),
    }
}

fn output(status: &str, battery: Option<&Battery>, detail: &str) -> Value {
    let text = battery
        .map(|b| format!("{}%{}", b.percent, if b.charging { " ⚡" } else { "" }))
        .unwrap_or_else(|| "—".into());
    let color = match battery {
        Some(b) if b.charging => "primary",
        Some(b) if b.percent <= 20 => "error",
        Some(_) => "secondary",
        None => "on_surface_variant",
    };
    json!({
        "status": status,
        "text": text,
        "glyph": if battery.is_some() { "mouse" } else { "mouse-off" },
        "color": color,
        "tooltip": format!("{}\nНажми для обновления", describe(battery, detail)),
        "percent": battery.map(|reading| reading.percent),
        "charging": battery.map(|reading| reading.charging),
        "millivolts": battery.map(|reading| reading.millivolts),
    })
}

fn read_battery(diagnose: bool) -> Result<Option<Battery>> {
    let devices = discover(Path::new("/sys/class/hidraw"), diagnose)?;
    let mut errors = Vec::new();
    let mut offline = false;
    for device in devices {
        if diagnose {
            eprintln!("{}: запрос заряда", device.display());
        }
        match read_device(&device) {
            Ok(Some(reading)) => return Ok(Some(reading)),
            Ok(None) => offline = true,
            Err(error) => errors.push(format!("{}: {error}", device.display())),
        }
    }
    if offline {
        Ok(None)
    } else {
        Err(errors.join("\n"))
    }
}

fn main() -> std::process::ExitCode {
    use std::process::ExitCode;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mode = args.first().and_then(|argument| argument.to_str());
    if args.len() > 1 || (!args.is_empty() && mode.is_none()) {
        eprintln!("Неверные параметры. См. --help");
        return ExitCode::from(2);
    }
    match mode {
        Some("-h" | "--help") => {
            println!(
                "mouse-charge [--percent | --json | --diagnose]\n\n\
                 Заряд LAMZU Maya (3554:f50d/f50f). Без параметров — текст.\n\
                 --percent   Только число от 0 до 100, без знака %\n\
                 --json      Данные для виджета, включая ошибки\n\
                 --diagnose  Показать найденные HID-интерфейсы\n\
                 --version   Версия программы"
            );
            return ExitCode::SUCCESS;
        }
        Some("-V" | "--version") => {
            println!("mouse-charge {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        None | Some("--percent" | "--json" | "--diagnose") => {}
        _ => {
            eprintln!("Неверные параметры. См. --help");
            return ExitCode::from(2);
        }
    }
    let result = read_battery(mode == Some("--diagnose"));
    let (status, battery, detail) = match &result {
        Ok(Some(reading)) => ("ok", Some(reading), ""),
        Ok(None) => (
            "offline",
            None,
            "Мышь спит, выключена или вне зоны действия",
        ),
        Err(error) => ("error", None, error.as_str()),
    };
    match mode {
        Some("--json") => println!("{}", output(status, battery, detail)),
        Some("--percent") => match battery {
            Some(reading) => println!("{}", reading.percent),
            None => {
                eprintln!("{detail}");
                return ExitCode::FAILURE;
            }
        },
        _ if result.is_err() => eprintln!("{}", describe(battery, detail)),
        _ => println!("{}", describe(battery, detail)),
    }
    ExitCode::from(u8::from(result.is_err()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn packet_pipe() -> (File, File) {
        use std::os::fd::FromRawFd;
        let mut fds = [-1; 2];
        // SAFETY: writable array of two descriptors. Packet mode preserves
        // report boundaries like hidraw, without needing USB or sockets.
        assert_eq!(
            unsafe {
                libc::pipe2(
                    fds.as_mut_ptr(),
                    libc::O_CLOEXEC | libc::O_NONBLOCK | libc::O_DIRECT,
                )
            },
            0
        );
        // SAFETY: pipe2 succeeded; each fd is newly owned exactly once.
        unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) }
    }

    #[test]
    fn real_poll_ignores_unrelated_reports_and_reads_battery() {
        let (mut input, mut peer) = packet_pipe();
        peer.write_all(&[2, 0, 0, 0, 0, 0, 0, 0]).unwrap();
        peer.write_all(&reply(BATTERY, 72)).unwrap();
        let response = read_response(&mut input, BATTERY).unwrap().unwrap();
        assert_eq!(battery_reply(&response).unwrap().percent, 72);
    }

    #[test]
    fn real_poll_timeout_sleeps_without_busy_loop() {
        fn cpu_seconds() -> f64 {
            let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
            // SAFETY: valid writable rusage; only read after a successful call.
            assert_eq!(
                unsafe { libc::getrusage(libc::RUSAGE_THREAD, usage.as_mut_ptr()) },
                0
            );
            let usage = unsafe { usage.assume_init() };
            (usage.ru_utime.tv_sec + usage.ru_stime.tv_sec) as f64
                + (usage.ru_utime.tv_usec + usage.ru_stime.tv_usec) as f64 / 1_000_000.0
        }
        let (mut input, _peer) = packet_pipe();
        let start = Instant::now();
        let cpu = cpu_seconds();
        assert!(read_response(&mut input, BATTERY).unwrap().is_none());
        let used = cpu_seconds() - cpu;
        assert!(start.elapsed() >= Duration::from_millis(900));
        // Wide tolerance for instrumented builds, but a spinning wait fails.
        assert!(used < 0.15, "Idle USB timeout consumed {used} CPU seconds");
    }

    #[test]
    fn real_poll_rejects_truncated_matching_report() {
        let (mut input, mut peer) = packet_pipe();
        peer.write_all(&[REPORT, BATTERY, 0]).unwrap();
        assert!(read_response(&mut input, BATTERY).is_err());
    }
    struct Fake {
        replies: VecDeque<Option<Vec<u8>>>,
        sent: Vec<u8>,
    }
    impl Transport for Fake {
        fn exchange(&mut self, request: [u8; 17]) -> Result<Option<Vec<u8>>> {
            self.sent.push(request[1]);
            Ok(self.replies.pop_front().unwrap())
        }
    }
    fn reply(command: u8, value: u8) -> Vec<u8> {
        let mut p = packet(command, None);
        p[6] = value;
        p.to_vec()
    }
    #[test]
    fn request_checksum_and_nonce() {
        assert_eq!(
            packet(BATTERY, None),
            [8, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x49]
        );
        let p = packet(HANDSHAKE, Some([0xff, 2, 3, 4]));
        assert_eq!(&p[5..10], &[8, 0xff, 2, 3, 4]);
        assert_eq!(p.iter().fold(0u8, |a, b| a.wrapping_add(*b)), 0x55);
    }
    #[test]
    fn complete_exchange_and_charge_parsing() {
        let mut b = reply(BATTERY, 87);
        b[7] = 1;
        b[8..10].copy_from_slice(&4100u16.to_be_bytes());
        let mut fake = Fake {
            replies: [None, Some(reply(ONLINE, 1)), Some(b)].into(),
            sent: vec![],
        };
        assert_eq!(
            query(&mut fake, [1; 4]).unwrap(),
            Some(Battery {
                percent: 87,
                charging: true,
                millivolts: 4100
            })
        );
        assert_eq!(fake.sent, [HANDSHAKE, ONLINE, BATTERY]);
    }
    #[test]
    fn sleeping_mouse_skips_battery_query() {
        let mut fake = Fake {
            replies: [None, Some(reply(ONLINE, 0))].into(),
            sent: vec![],
        };
        assert_eq!(query(&mut fake, [1; 4]).unwrap(), None);
        assert_eq!(fake.sent, [HANDSHAKE, ONLINE]);
    }
    #[test]
    fn missing_online_is_error_not_zero() {
        let mut fake = Fake {
            replies: [None, None].into(),
            sent: vec![],
        };
        assert!(query(&mut fake, [1; 4]).is_err());
        let value = output("error", None, "Нет доступа");
        assert!(value["percent"].is_null());
        assert_eq!(value["text"], "—");
    }
    #[test]
    fn reject_malformed_battery_and_accept_real_zero() {
        assert!(battery_reply(&[0; 17]).is_err());
        assert!(battery_reply(&reply(BATTERY, 101)).is_err());
        assert!(battery_reply(&reply(BATTERY, 50)[..10]).is_err());
        assert_eq!(battery_reply(&reply(BATTERY, 0)).unwrap().percent, 0);
        let mut bad = reply(BATTERY, 50);
        bad[7] = 255;
        assert!(battery_reply(&bad).is_err());
    }
    #[test]
    fn discovery_rejects_other_hardware_and_motion_interface() {
        let descriptor = [0x06, 0x02, 0xff, 0x85, 8, 0x95, 0x10, 0x91, 0];
        assert!(supported_id("HID_ID=0003:00003554:0000F50D\n"));
        assert!(supported_id("HID_ID=0003:00003554:0000F50F\n"));
        assert!(!supported_id("HID_ID=0003:000036B0:0000352F\n"));
        assert!(supported_descriptor(&descriptor));
        assert!(!supported_descriptor(&[5, 1, 9, 2]));
    }

    #[test]
    fn charging_takes_priority_over_low_battery() {
        let mut reading = Battery {
            percent: 20,
            charging: false,
            millivolts: 3750,
        };
        assert_eq!(output("ok", Some(&reading), "")["color"], "error");
        reading.charging = true;
        let data = output("ok", Some(&reading), "");
        assert_eq!(data["color"], "primary");
        assert_eq!(data["text"], "20% ⚡");
        assert_eq!(data["millivolts"], 3750);
        assert!(!describe(Some(&reading), "").contains("Нажми"));
    }

    #[test]
    fn zero_is_distinct_from_offline() {
        let empty = battery_reply(&reply(BATTERY, 0)).unwrap();
        assert_eq!(output("ok", Some(&empty), "")["percent"], 0);
        let offline = output("offline", None, "Нет связи");
        assert_eq!(offline["glyph"], "mouse-off");
        for field in ["percent", "charging", "millivolts"] {
            assert!(offline[field].is_null());
        }
    }
}
