# vclip — Spec rà soát kiến trúc và hardening

Cỡ: L (tổng thể; chia thành 9 gói S/M ship độc lập, xem mục 6)
Ngày rà soát: 2026-12-09
Commit rà soát: `c707ac4` (`main` = `origin/main`, cây làm việc sạch)
Môi trường đo: Ubuntu 26.04, GNOME Shell 50.1 (Wayland), IBus 1.5.34-rc2, Rust 1.99, 1 màn hình 3072×1920 scale 2 (`Xft.dpi` 192)

## 1. Kết luận

vclip có nền tảng đúng: chạy ngoài gnome-shell, bắt clipboard qua Xwayland/XFixes, ghi file atomic với quyền
0600, không ghi nội dung clipboard vào log. Mã sạch (clippy mặc định 0 cảnh báo, `cargo fmt` sạch, 10/10 test
qua) và daemon nhẹ (5,4 MB RAM, 508 ms CPU sau 16 giờ, 0 lỗi trong lần chạy hiện tại).

Không cần viết lại kiến trúc. Ba việc nên làm trước, theo thứ tự:

1. **Giới hạn kích thước khi bắt clipboard** (F1). Hiện một lần copy 500 MB sẽ được đọc hết vào RAM, ghi vào
   `history.json` và làm picker đứng hình ở mọi lần mở sau.
2. **Auto-paste dựa trên tín hiệu thật thay vì `sleep`** (F2). Hiện daemon ngủ cố định 150 ms (thêm 300 ms ở
   lần dán đầu) rồi bấm phím, không kiểm tra focus đã về app đích hay chưa.
3. **Test tích hợp cho phần X11 và CI** (F3). `fetch`/INCR/`serve`/`capture` là phần rủi ro nhất và hiện có
   0 test; 10 test hiện có chỉ phủ các hàm thuần.

Phần còn lại là vệ sinh an toàn bộ nhớ, chẩn đoán, hiệu năng picker, quyền riêng tư và đóng gói.

## 2. Hiện trạng

### 2.1 Kiến trúc

| Thành phần | File | Dòng | Vai trò |
|---|---|---|---|
| Daemon | `src/daemon.rs` | 385 | Luồng chính: vòng lặp sự kiện X11 (XFixes → `capture`, `SelectionRequest` → `serve`). Mỗi lệnh từ socket chạy trên một thread riêng. |
| Lưu trữ | `src/store.rs` | 544 | `history.json`, `settings.json`, thư mục `images/`, phân loại nội dung, nhập Copyous. |
| Caret | `src/caret.rs` | 185 | Thread riêng nghe 4 method của IBus `InputContext` để biết vị trí con trỏ văn bản. |
| Dán | `src/paste.rs` | 119 | Bàn phím ảo uinput "vclip auto-paste", chỉ đăng ký 4 phím. |
| Picker | `src/ui.rs` | 1.232 | Tiến trình `vclip show` (egui/eframe, chạy như client X11), tạo mới mỗi lần Super+V. |

IPC: Unix socket trong `$XDG_RUNTIME_DIR`, giao thức một dòng văn bản mỗi kết nối. `vclip.sock` nhận
`paste|copy|pin|delete ID`, `clear`, `caret`. `vclip-ui.sock` dùng cho việc bật/tắt picker. Picker đọc thẳng
`history.json`; daemon là tiến trình duy nhất ghi file này.

### 2.2 Số liệu đã đo

| Hạng mục | Kết quả |
|---|---|
| `cargo test` | 10/10 qua |
| `cargo clippy --all-targets` | 0 cảnh báo (mức pedantic: 53, chỉ để tham khảo) |
| `cargo fmt --check`, `shellcheck install.sh` | sạch |
| Daemon đang chạy | 16 giờ, 5,4 MB RAM (đỉnh 6,8 MB), 4 thread, 0 dòng lỗi |
| Binary | 18,7 MB, chưa strip, không có `[profile.release]` |
| Phụ thuộc | 241 crate trong cây, khoảng 28 crate trùng phiên bản |
| Dữ liệu | 50 mục (30 Text, 10 Image, 6 Link, 2 File, 1 Files, 1 Code); mục văn bản lớn nhất 5.682 ký tự; `images/` 2,3 MB, ảnh lớn nhất 2212×950 |
| Xwayland | kích thước request tối đa 16.777.212 byte |
| `unsafe` | 5 khối (4 ở `paste.rs`, 1 ở `ui.rs`) |

Chưa đo: thời gian từ lúc bấm Super+V đến frame đầu tiên của picker. Đo trực tiếp sẽ bật cửa sổ và cướp focus
trên desktop đang dùng, nên việc đo được đưa vào gói WP6.

## 3. Đánh giá kiến trúc

### 3.1 Giữ nguyên

- **Daemon tách khỏi picker.** Picker crash không mất lịch sử; lúc rảnh không giữ GPU/RAM cho UI.
- **Clipboard qua Xwayland + XFixes.** Một Wayland client không focus thì không đọc được clipboard trên
  Mutter; cách này đang chạy ổn (50 mục thật, 0 lỗi).
- **Picker là cửa sổ X11.** Cần để tự đặt vị trí và ẩn khỏi taskbar/Alt+Tab.
- **Ghi atomic (tmp + `fsync` + `rename`), thư mục 0700, file 0600**; file lịch sử hỏng được đổi tên giữ lại
  thay vì ghi đè (`store.rs:170-181`).
- **Quyền riêng tư của log:** không dòng log nào chứa nội dung clipboard.
- **Match rule IBus chỉ nêu 4 method**, nên không phím bấm hay văn bản nào của bộ gõ đến được vclip.
- **uinput thả hết phím kể cả khi lỗi** (`paste.rs:114-117`), nên không kẹt modifier.
- **`wait_for` vẫn phục vụ `SelectionRequest` trong lúc chờ** (`daemon.rs:146`), nên capture không chặn paste.
- **Thứ tự khoá an toàn:** `entries` và `owned` không bao giờ lồng nhau; `paste` nhả `entries` trước khi gọi X.

### 3.2 Không làm

- **Không chuyển sang picker thường trú** (cửa sổ ẩn, hiện lại khi bấm phím) trước khi có số đo. Nó đổi
  60–100 MB RAM thường trực và rắc rối focus lấy vài chục ms. Chỉ xét lại nếu sau WP6 thời gian mở vẫn vượt
  ngưỡng.
- **Không tách workspace thành nhiều crate.** Daemon link cả egui nhưng RAM thực chỉ 5,4 MB nhờ demand paging.
- **Không thay zbus** bằng D-Bus tự viết, dù zbus chỉ phục vụ một tính năng.
- **Không thêm INCR chiều gửi, `MULTIPLE`, `TIMESTAMP`.** WP1 đặt trần lưu trữ bằng trần gửi, nên mọi thứ đã
  lưu đều dán lại được.

## 4. Phát hiện

Mức: **P1** ảnh hưởng người dùng thật hoặc rủi ro mất ổn định; **P2** nên sửa; **P3** dọn dẹp.

| ID | Mức | Vị trí | Vấn đề | Hệ quả |
|---|---|---|---|---|
| F1 | P1 | `daemon.rs:156-203`, `:222-268` | `fetch` không có trần: `get_property` xin tới `u32::MAX/4`, vòng INCR nối `buf` vô hạn. Văn bản lưu nguyên vào `history.json`. | Copy rất lớn làm daemon phình RAM, mỗi lần copy sau ghi lại cả file kèm `fsync`, picker phải parse và dựng layout toàn bộ. Payload trên 16 MB còn không dán lại được. |
| F2 | P1 | `daemon.rs:373`, `paste.rs:76` | Bấm phím sau `sleep(150 ms)` cố định; lần đầu thêm `sleep(300 ms)` chờ Mutter nhận thiết bị uinput. Không kiểm tra picker đã đóng và focus đã về app. | Máy chậm hoặc đang tải: phím dán rơi vào cửa sổ sai hoặc mất. Lần dán đầu sau khi daemon khởi động chậm 450 ms. |
| F3 | P1 | `src/` (không có `tests/`, không có `.github/`) | `fetch`, INCR, `serve`, `capture`, `handle_client` không có test; không có CI. | Mọi thay đổi ở phần giao thức X11 chỉ kiểm tra được bằng tay. |
| F4 | P2 | `ui.rs:158` so với `:179` | `remove_var("WAYLAND_DISPLAY")` chạy **sau** khi đã spawn thread listener, nhưng chú thích `SAFETY` ghi "single-threaded here". | Chú thích sai. Thực tế chưa lỗi vì thread kia chỉ đọc env qua `std` (có khoá), nhưng đây là điều kiện an toàn không được đảm bảo bằng cấu trúc mã. |
| F5 | P2 | `Cargo.toml` (thiếu `[profile.release]`), `daemon.rs:103-115` | `panic = unwind`: panic trong thread caret hoặc thread lệnh chỉ giết thread đó. | Daemon sống dở: mất theo dõi caret vĩnh viễn mà systemd không khởi động lại. Binary 18,7 MB chưa strip làm chậm khởi động picker. |
| F6 | P2 | `ui.rs:340-347`, `daemon.rs:374` | Daemon không chạy hoặc `/dev/uinput` không ghi được thì picker vẫn đóng bình thường; lỗi chỉ vào stderr/journal. | Người dùng bấm Enter và không có gì xảy ra, không biết vì sao. |
| F7 | P2 | `ui.rs:1108`, `:1151-1154`, `:1203-1216` | `egui_extras` bỏ qua `SizeHint` (`image_loader.rs:92`), nên mỗi lần mở picker giải mã ảnh ở kích thước gốc cho một card 330×84. Mục File trỏ tới `.png` bất kỳ cũng bị giải mã nguyên cỡ; `Path::exists()` chạy mỗi frame. | Với ảnh hiện có (tới 2212×950) là vài MB RGBA mỗi ảnh mỗi lần mở. Một file PNG rất lớn trong lịch sử làm picker khựng. |
| F8 | P2 | `ui.rs:1185-1197`, `:1130-1138`, `:1175`, `:293-303` | Xem trước cắt theo số dòng nhưng không cắt độ dài dòng; tìm kiếm gọi `to_lowercase()` trên toàn bộ nội dung mọi mục ở mỗi frame. | Một mục một dòng dài (JSON nén, base64) làm layout và tìm kiếm chậm theo kích thước mục. |
| F9 | P2 | `daemon.rs:51-57` | Kiểm tra "đã chạy" bằng `connect`, rồi `remove_file` + `bind`: có khe TOCTOU. | Hai daemon khởi động cùng lúc thì cả hai cùng sống, cùng ghi `history.json`. Mỗi lần dò còn sinh dòng log `unknown command ""`. |
| F10 | P2 | `daemon.rs:216-218`, toàn bộ luồng capture | Chỉ bỏ qua mục có `x-kde-passwordManagerHint`. Không có tạm dừng ghi, không có hết hạn. | Mật khẩu copy từ trình duyệt, terminal, file `.env` nằm dạng rõ trên đĩa đến khi bị đẩy ra khỏi 50 mục; mục đã ghim thì vĩnh viễn. |
| F11 | P2 | Môi trường máy này | `GTK_IM_MODULE=ibus` đang đặt trong môi trường user. Theo mã nguồn IBus, app GTK trên Wayland khi đó gọi `SetCursorLocationRelative`, không nằm trong match rule. | Nhiều khả năng picker không mở tại con trỏ trong các app GTK thuần mà rơi về vị trí dự phòng. Chưa kiểm chứng trên máy (xem mục 9). |
| F12 | P3 | `daemon.rs:169` | Điều kiện nhận `SelectionNotify` không so `time`. | Sau một lần `fetch` hết hạn 2 giây, phản hồi đến muộn bị nhận nhầm cho lần `fetch` kế tiếp cùng target: lần copy đó bị bỏ sót. |
| F13 | P3 | `daemon.rs:123-131` | Không xử lý `SelectionClear`. | `owned` (có thể là vài MB ảnh) nằm trong RAM đến lần chọn kế tiếp. |
| F14 | P3 | `caret.rs:31-41`, `:97-103`, `:49` | `failing` không bao giờ đặt lại `false`; khi không có panel, mỗi message IBus kèm một lần gọi `GetNameOwner`; không có IBus thì spawn `ibus address` 10 giây một lần mãi mãi. | Sự cố IBus lần hai trở đi không được log; tốn CPU vô ích trên máy không dùng GNOME/IBus. |
| F15 | P3 | `paste.rs:69-71`, `:26-29` | Tham số ioctl truyền dạng `c_int` qua hàm variadic trong khi kernel đọc `unsigned long`; hằng số ioctl giả định cách mã hoá `_IOC` chung. | Chạy đúng trên x86_64 do trình biên dịch zero-extend, nhưng không được ngôn ngữ đảm bảo. Sai trên mips/powerpc/sparc. |
| F16 | P3 | `store.rs:170-181`, `:122-124` | Một mục không parse được (ví dụ `Kind` mới sau khi hạ phiên bản) làm cả `history.json` bị gạt sang bên. Một giá trị settings lạ làm mọi setting về mặc định. | Người dùng thấy lịch sử trống sau khi đổi phiên bản, dù file vẫn còn. |
| F17 | P3 | `daemon.rs:226-229`, `store.rs:38` | Tên file ảnh lấy từ `DefaultHasher` (thuật toán không được cam kết ổn định); `history.json` lưu đường dẫn tuyệt đối; không dọn ảnh mồ côi. | Đổi toolchain có thể tạo bản trùng; đổi `XDG_DATA_HOME` làm mất ảnh; crash giữa lúc ghi ảnh để lại file rác. |
| F18 | P3 | `vclip.service`, `install.sh`, README mục Uninstall | Unit ghi cứng `%h/.cargo/bin`; không có gỡ cài đặt tự động; `install.sh` bỏ `<Super>v` của GNOME và tắt Copyous mà không có đường khôi phục; unit không có chỉ thị hardening; `RestartSec=2` sát ngưỡng `StartLimitBurst` 5 lần/10 giây. | Cài với `CARGO_HOME` khác thì service không chạy; gỡ thủ công dễ sót. |
| F19 | P3 | `ui.rs` (1.232 dòng) | Một file chứa 6 mối quan tâm: giao thức một-thể-hiện (`:41-145`), đặt vị trí, X11, widget, icon, chụp màn hình. | Khó đọc và khó review; không ảnh hưởng hành vi. |
| F20 | P3 | `ui.rs:220-244` | Đường dẫn font ghi cứng theo Ubuntu; không có font dự phòng CJK; không bật AccessKit. | Trên distro khác tiếng Việt hiện ô vuông; văn bản Trung/Nhật/Hàn hiện ô vuông; trình đọc màn hình không thấy picker. |
| F21 | P3 | `~/.local/share/vclip/images/copyous-*.png` trên máy này | 3 file nhập từ Copyous có quyền 0664 (bản build cũ). | Không lộ vì thư mục cha 0700; chỉ cần `chmod 600` một lần. |

## 5. Thiết kế các gói thay đổi

Mỗi gói ship độc lập, theo vòng: test trước → thay đổi nhỏ nhất → `cargo test && cargo clippy -- -D warnings`.

### WP1 — Trần kích thước khi bắt clipboard (S, sửa F1)

- Trần tính một lần lúc khởi động: `limit = min(16 MiB, conn.maximum_request_bytes() - 1024)`. Dùng chung
  cho văn bản và ảnh, để mọi thứ đã lưu đều dán lại được.
- `fetch` nhận thêm `limit`:
  - Không INCR: xin `long_length = limit/4 + 1`; nếu `bytes_after > 0` thì xoá property và trả `None`.
  - INCR: giá trị của property `INCR` là cận dưới kích thước; lớn hơn `limit` thì từ chối ngay. Trong vòng
    lặp, khi `buf.len() > limit` thì bỏ `buf`, tiếp tục nhận và vứt chunk tối đa 5 giây rồi dừng. Việc này
    để chủ selection không bị treo và chunk muộn không lẫn sang lần `fetch` sau.
- Log một dòng không chứa nội dung: `skipped: over <limit> bytes`.
- Chấp nhận: copy 20 MiB văn bản thì lịch sử không đổi và RAM daemon sau đó dưới 20 MB; copy 1 MiB qua INCR
  thì được lưu đúng từng byte.

### WP2 — Auto-paste theo tín hiệu (M, sửa F2)

- Tạo thiết bị uinput ngay khi daemon khởi động nếu `auto_paste` bật, trên thread nền; giữ đường tạo lười làm
  dự phòng. Lần dán đầu không còn mất 300 ms.
- Picker gửi `paste ID WIN` với `WIN` là id cửa sổ X11 của nó. Thay cho `sleep(150 ms)`, daemon đọc
  `_NET_ACTIVE_WINDOW` trên root mỗi 10 ms, tối đa 500 ms, đến khi khác `WIN`, rồi chờ thêm 30 ms và bấm
  phím. Quá 500 ms thì **không bấm**, chỉ log: không dán còn hơn dán nhầm cửa sổ.
- Lệnh `paste ID` không kèm `WIN` giữ hành vi cũ, để picker cũ vẫn chạy với daemon mới trong lúc nâng cấp.
- Chấp nhận: 100 lần dán liên tiếp vào Text Editor và vào terminal, 0 lần trượt; lần dán đầu sau
  `systemctl --user restart vclip` thành công.
- Cần spike 30 phút trước khi làm (xem mục 9, câu hỏi 2).

### WP3 — Test tích hợp X11 và CI (M, sửa F3)

- `tests/x11_selection.rs` chạy binary thật (`CARGO_BIN_EXE_vclip daemon`) với `XDG_RUNTIME_DIR` và
  `XDG_DATA_HOME` tạm, trên một X server ảo. Test tự bỏ qua khi không có biến `VCLIP_TEST_DISPLAY`.
- Trong file test có một "chủ selection giả" viết bằng `x11rb` (đã là phụ thuộc), cấu hình được danh sách
  target, hỗ trợ gửi INCR và chế độ không trả lời. Không cần `xclip`.
- CI GitHub Actions một job: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`,
  rồi `xvfb-run -a` cho test tích hợp.
- Kịch bản ở mục 7.

### WP4 — Vệ sinh an toàn và crash-only (S, sửa F4, F5, F9, F12, F13, F14, F15)

- `ui::toggle`: sau `acquire`, gọi `x11::work_area()` và `remove_var` **trước** khi spawn thread listener;
  sửa chú thích `SAFETY` cho đúng.
- `Cargo.toml`: `[profile.release]` với `panic = "abort"`, `strip = true`, `lto = "thin"`,
  `codegen-units = 1`. Mọi panic giết cả tiến trình và systemd khởi động lại.
- Daemon một-thể-hiện bằng `flock(LOCK_EX | LOCK_NB)` trên `$XDG_RUNTIME_DIR/vclip.lock`, giữ suốt đời tiến
  trình (`libc` đã có sẵn). Bỏ đoạn dò bằng `connect`.
- `fetch`: thêm điều kiện `n.time == time` khi nhận `SelectionNotify`.
- Vòng lặp chính: `SelectionClear` thì xoá `owned`.
- `caret::watch`: đặt lại `failing` sau khi kết nối thành công; tra tên panel tối đa một lần mỗi 5 giây;
  thời gian chờ thử lại tăng dần 10 → 60 giây.
- `paste.rs`: ép tham số ioctl sang `libc::c_ulong`; thêm `#[cfg]` chỉ cho biên dịch trên kiến trúc dùng
  `_IOC` chung (x86_64, aarch64, riscv64).

### WP5 — Chẩn đoán (M, sửa F6, F11)

- Lệnh `vclip doctor` in từng dòng `ok|warn|fail`: socket daemon, quyền ghi `/dev/uinput`, kết nối X,
  `ibus address`, `GTK_IM_MODULE`/`QT_IM_MODULE`, phím tắt Super+V đang trỏ vào đâu, quyền thư mục dữ liệu.
- Lệnh socket `status` trả `uinput=ok|denied caret=on|off`. Trang Settings hiện cảnh báo dưới ô auto-paste
  khi `uinput=denied`.
- Picker hiện một dòng báo trong header khi không kết nối được `vclip.sock` lúc mở, thay vì im lặng.

### WP6 — Hiệu năng picker (M, sửa F7, F8)

- Bước 0, bắt buộc trước: `VCLIP_TRACE=1` in mốc thời gian (bắt đầu `main`, có socket, có cửa sổ, frame đầu).
  Ngưỡng: P95 từ `main` đến frame đầu ≤ 150 ms trên máy này. Ghi số đo vào PR.
- Ảnh thu nhỏ: khi capture, daemon ghi thêm `images/<hash>.thumb.png` (tối đa 660×168, cắt kiểu cover) bằng
  `image::imageops` (đã là phụ thuộc). Picker chỉ nạp ảnh thu nhỏ; mục cũ chưa có thì daemon tạo bù lúc
  khởi động.
- Mục File trỏ tới PNG: `stat` một lần khi nạp lịch sử; chỉ xem trước nếu file dưới 2 MB.
- Xem trước văn bản: cắt mỗi dòng còn 400 ký tự trước khi dựng layout. Chuỗi chữ thường để tìm kiếm tính
  một lần trong `Picker::new`.
- Nếu sau các bước trên vẫn vượt ngưỡng thì mới mở spec riêng cho picker thường trú.

### WP7 — Quyền riêng tư (M, sửa F10; cần quyết định, xem mục 9)

- "Tạm dừng ghi": công tắc trong Settings, kèm lệnh `vclip pause` và `vclip resume`. Khi tạm dừng, daemon
  bỏ qua mọi `XfixesSelectionNotify`.
- Hết hạn tuỳ chọn: mục chưa ghim cũ hơn N ngày bị xoá khi khởi động và sau mỗi lần thêm. Mặc định tắt.
- Chỉ thị hardening tối thiểu cho unit: `NoNewPrivileges=yes`, `LockPersonality=yes`, `MemoryMax=256M`,
  `RestrictAddressFamilies=AF_UNIX`. Phải thử trên máy thật vì daemon gọi tiến trình con `ibus address`.
- Vận hành trên máy này: user đang ở nhóm `input`, tức mọi tiến trình của user đọc được mọi phím bấm. Chuyển
  sang luật udev `uaccess` như README khuyên rồi rời nhóm `input`. Thay đổi nhóm chỉ có hiệu lực sau khi
  đăng nhập lại, nên gộp vào lần khởi động lại máy kế tiếp.

### WP8 — Đóng gói (S, sửa F18)

- `install.sh` sinh unit với đường dẫn binary thật
  (`${CARGO_INSTALL_ROOT:-${CARGO_HOME:-$HOME/.cargo}}/bin/vclip`) thay vì copy file tĩnh.
- `install.sh --uninstall`: dừng và gỡ service, xoá phím tắt tuỳ biến khỏi danh sách, trả `<Super>v` cho
  `toggle-message-tray`. Không tự xoá dữ liệu; in đường dẫn để người dùng tự quyết.
- Unit: `RestartSec=3`.
- README: thêm mục về `GTK_IM_MODULE` và `vclip doctor`.

### WP9 — Định dạng dữ liệu bền hơn (S, sửa F16, F17, F21)

- `load_from`: parse thành `Vec<serde_json::Value>` rồi chuyển từng mục; mục lỗi bị bỏ qua và đếm trong log.
  Chỉ gạt cả file sang bên khi file không phải mảng JSON.
- `Settings::parse`: trường nào lỗi thì trường đó về mặc định, các trường khác giữ nguyên.
- `history.json` lưu tên file ảnh; khi đọc, đường dẫn tuyệt đối cũ vẫn được chấp nhận.
- Khi khởi động: xoá file `*.png` trong `images/` không còn mục nào trỏ tới; `chmod 600` các file còn lại.
- Tách `ui.rs` (F19) làm kèm khi WP5/WP6 chạm vào file: `ui/instance.rs`, `ui/place.rs`, `ui/card.rs`,
  `ui/icons.rs`, không đổi hành vi.

## 6. Thứ tự ship

| Thứ tự | Gói | Cỡ | Phụ thuộc |
|---|---|---|---|
| 1 | WP4 vệ sinh an toàn | S | không |
| 2 | WP3 test tích hợp + CI | M | không |
| 3 | WP1 trần kích thước | S | WP3 (để có test) |
| 4 | WP2 auto-paste theo tín hiệu | M | spike câu hỏi 2 |
| 5 | WP5 chẩn đoán | M | không |
| 6 | WP6 hiệu năng picker | M | số đo bước 0 |
| 7 | WP9 định dạng dữ liệu | S | WP3 |
| 8 | WP8 đóng gói | S | WP5 |
| 9 | WP7 quyền riêng tư | M | quyết định ở mục 9 |

WP4 đi trước vì nhỏ, không đổi hành vi nhìn thấy được, và `panic = "abort"` làm mọi lỗi về sau lộ ra ngay.

## 7. Test Scenarios

Tích hợp (WP3), mỗi kịch bản một test:

| ID | Kịch bản | Kết quả mong đợi |
|---|---|---|
| T1 | Chủ giả đưa `UTF8_STRING` "xin chào" | 1 mục `Text`, nội dung khớp, `history.json` quyền 0600 |
| T2 | Văn bản 1 MiB gửi bằng INCR | 1 mục, khớp từng byte |
| T3 | Target có `x-kde-passwordManagerHint` | Lịch sử không đổi |
| T4 | Chỉ có `image/png` | 1 mục `Image`, file trong `images/` quyền 0600 |
| T5 | `image/png` kèm `UTF8_STRING` | 1 mục `Text`, không có file ảnh mới |
| T6 | `text/uri-list` 1 dòng và 3 dòng | `File` và `Files` |
| T7 | Gửi `copy ID` rồi xin `TARGETS` và `UTF8_STRING` từ daemon | Danh sách target đúng, nội dung khớp, mục được đưa lên đầu |
| T8 | Văn bản vượt trần (WP1) | Lịch sử không đổi, daemon còn sống |
| T9 | Copy cùng nội dung 2 lần | 1 mục, `time` mới hơn |
| T10 | Chủ không trả lời, sau đó một chủ khác copy bình thường | Lần đầu hết hạn sau 2 giây, lần sau vẫn được lưu (F12) |
| T11 | Khởi động 2 daemon cùng lúc (WP4) | Đúng 1 tiến trình còn sống |
| T12 | `history.json` có 1 mục `kind` lạ giữa 3 mục hợp lệ (WP9) | Nạp được 3 mục, file không bị gạt sang bên |

Thủ công trên desktop thật (không tự động hoá được): 100 lần dán của WP2; mở picker tại con trỏ trong
Text Editor, Chromium, terminal; `vclip doctor` trên máy thiếu quyền uinput.

## 8. Security

- **Mô hình tin cậy:** mọi tiến trình cùng user được coi là tin cậy. Chúng vốn đọc được `history.json` và
  kết nối được socket trong `$XDG_RUNTIME_DIR` (0700). vclip không cố chống lại chúng; README nên ghi rõ
  điều này.
- **Bề mặt mới của spec này:** lệnh `status`, `pause`, `resume` trên socket hiện có, cùng mô hình tin cậy.
  `paste ID WIN` chỉ dùng `WIN` để so sánh với `_NET_ACTIVE_WINDOW`, không dùng làm đích gửi sự kiện.
- **uinput:** thiết bị chỉ đăng ký 4 phím và chỉ phát tổ hợp dán. Rủi ro thật nằm ở quyền trên
  `/dev/uinput` và nhóm `input` (WP7), không nằm ở mã vclip.
- **Dữ liệu nhạy cảm:** lịch sử là văn bản rõ trên đĩa. WP7 thêm tạm dừng và hết hạn; mã hoá khi lưu không
  nằm trong phạm vi vì khoá sẽ nằm cùng user.
- **Xoá file:** `drop_entry_files` xoá đường dẫn lấy từ `history.json`. Sau WP9 chỉ xoá bên trong
  `images_dir()`, nên một `history.json` bị sửa tay không dẫn đến xoá file ngoài thư mục dữ liệu.
- **Log:** giữ nguyên tắc không ghi nội dung clipboard; các dòng log mới chỉ ghi kích thước và mã lỗi.

## 9. Chưa kiểm chứng và cần quyết định

1. **Mutter 50 có `ext-data-control-v1` không? Đã xác nhận: không** (2026-12-09, `wayland-info` 1.3.0 trên
   GNOME Shell 50.1). Trong 40 global Mutter công bố cho client thường không có `data_control` nào; về
   clipboard chỉ có `wl_data_device_manager` v3 và `zwp_primary_selection_device_manager_v1`. Quyết định
   "clipboard qua Xwayland" ở mục 3.1 giữ nguyên, không cần spec thay thế.
2. **`_NET_ACTIVE_WINDOW` có đổi khi focus về một cửa sổ Wayland thuần không?** WP2 dựa vào điều này. Kiểm
   tra bằng `xprop -root -spy _NET_ACTIVE_WINDOW` rồi chuyển focus giữa app X11 và app Wayland. Nếu không
   đổi, phương án thay thế: picker gửi `copy ID` lúc chọn, rồi gửi lệnh `press` sau khi `run_native` trả về.
3. **F11 (`GTK_IM_MODULE=ibus`)** suy ra từ mã nguồn IBus, chưa quan sát trên máy. Kiểm tra: mở Text Editor,
   gõ vài chữ, bấm Super+V xem picker mở ở con trỏ hay ở giữa màn hình. Nếu rơi về giữa, cách sửa nằm ở
   cấu hình `im-config`, không nằm ở vclip.
4. **Thời gian mở picker** chưa đo (xem 2.2); là bước 0 của WP6.
5. **Quyết định của chủ dự án cho WP7:** có cần tạm dừng ghi và hết hạn không, và mặc định hết hạn là tắt
   hay 30 ngày. Spec đề xuất: có cả hai, hết hạn mặc định tắt.
6. **Hardening unit** (WP7) chưa thử; `RestrictAddressFamilies=AF_UNIX` cần xác nhận không chặn X11 và IBus.

## 10. Ngoài phạm vi

Đa màn hình theo từng monitor (đã ghi trong Known limits; máy này 1 màn hình), xem trước link, tô màu cú
pháp, thẻ, mã QR, đồng bộ giữa các máy, định dạng ảnh ngoài PNG, giao diện sáng và màu nhấn theo hệ thống,
i18n, AccessKit và font CJK (F20, ghi nhận, chưa lên lịch).
