# host-windows — cabledeck-host

CableDeck'in Windows motoru. Takılan Android cihazı Android Open Accessory v2 (AOA2) moduna
alır ve doğrudan USB bulk hattı üzerinden konuşur (tethering, adb, cihazda ayar yok; libusb:
WinUSB + UsbDk arka uçları). Her bağlantıda bir sanal ekran açar, HEVC görüntüyle Opus
sesi `docs/PROTOCOL.md`'ye göre gönderir. Ses paylaşılırken Windows varsayılan çıkışı sanal hatta
alınır, oturum bitince (ya da çökme sonrası ilk açılışta) eski cihaza geri verilir.

```
crates/cabledeck-protocol   Kablo protokolü (başlık, CONTROL JSON, Annex-B yardımcıları) + testler
crates/cabledeck-host       Uygulama
  src/aoa.rs         AOA2: cihazı bul, 0xC0/51 + 0x40/52 ×6 + 0x40/53 ile aksesuar moduna al,
                     18D1:2D00/2D01 bulk IN/OUT hattı (UsbLink)
  src/transport.rs   Link: oturumun bayt hattı (USB bulk; geliştirme için --connect TCP)
  src/audio_route.rs IPolicyConfig: varsayılan çıkışı sanal hatta al / geri ver (restore dosyası)
  src/status.rs      --gui: stdout'a `@cd {json}` durum satırları
  src/gpu_select.rs  Kodlayıcı GPU'su (ad, iGPU/dGPU, üretici) → kontrol paneli
  src/driver_ctl.rs  Legacy UD IddCx sürücüsüne IOCTL; VirtualMonitor (RAII): drop = ekran kaldırılır
  src/vdd.rs         İmzalı VirtualDrivers VDD: vdd_settings.xml mod ekleme + RELOAD_DRIVER (pipe)
  src/display.rs     Ekranı topolojide bulma (VDD, "UD Virtual", ikincil, birincil), mod ayarı
  src/gpu.rs         DXGI adaptör listesi
  src/gpu_select.rs  Sanal ekranın GPU'su; yakalayan adaptöre göre kodlayıcı sırası
  src/capture.rs     DXGI Desktop Duplication + imleç + GPU'da BGRA→NV12 (BT.709)
  src/video.rs       Kodlama döngüsü, IDR istekleri, VPS/SPS/PPS garantisi, kuyruk taşmasında kare atlama
  src/audio.rs       WASAPI loopback → Opus 48 kHz stereo, 10 ms
  src/session.rs     Handshake (hello → sanal ekran → config → akış), ping/pong, kopma
  csrc/ud_ffmpeg.c   İnce FFmpeg köprüsü (hevc_qsv zero-copy, hevc_nvenc, hevc_nvenc-h264|amf|amf-h264|x264, libx264, libopus)
```

## GPU kuralı

Kodlayıcı, yakalanan ekranın adaptörünü izler: NVIDIA → NVENC, Intel → QSV, AMD → AMF;
hiçbiri açılmazsa `libnvenc-h264|amf|amf-h264|x264`.

- Yakalama cihazı **her zaman** yakalanan ekranın bağlı olduğu adaptörde oluşturulur. Hibrit
  dizüstünde sanal ekran entegre GPU'ya sabitlenir; MUX / dGPU-only modda NVIDIA'dadır.
- QSV ve (yakalama NVIDIA'daysa) NVENC sıfır-kopya çalışır: NV12 doku aynı D3D11 cihazında kalır.
- Intel yakalayıp QSV açılamazsa NVENC'e düşülür: NV12 kare sistem belleğine okunup diğer GPU'ya
  yüklenir. `diag` bunu "Çapraz GPU" uyarısıyla gösterir.

## Derleme

Gereksinimler: Rust (MSVC), Visual Studio Build Tools (C derleyicisi), FFmpeg shared dev paketi.

```powershell
.\scripts\setup-deps.ps1          # FFmpeg (BtbN, gpl-shared: hevc_qsv + hevc_nvenc + libopus) → third_party\ffmpeg
cargo build --release
cargo test
```

`.cargo/config.toml`, `FFMPEG_DIR` değişkenini `third_party/ffmpeg`'e yönlendirir. Ortamda
`FFMPEG_DIR` zaten tanımlıysa o kullanılır. Build betiği FFmpeg DLL'lerini `target\<profil>\`
altına kopyalar. Dağıtırken `cabledeck-host.exe` ile `third_party\ffmpeg\bin\*.dll` dosyalarını aynı
klasöre koyun.

## Çalıştırma

```powershell
.\target\release\cabledeck-host.exe              # sürücü kurulu olmalı (driver-idd/README.md)
.\target\release\cabledeck-host.exe --self-test  # sürücü/tablet olmadan: politika + yakalama + QSV + Opus testi
.\target\release\cabledeck-host.exe --help
```

| Seçenek | Açıklama |
|---|---|
| `--encoder auto\|qsv\|qsv-h264\|nvenc\|nvenc-h264\|amf\|amf-h264\|x264` | Varsayılan `auto` (ya da `CABLEDECK_ENCODER`): yakalayan GPU'nun kodlayıcısı (GPU kuralı), son çare `libx264` |
| `--display auto\|vdd\|idd\|secondary\|mirror` | Yakalanan ekran. `auto`: VDD → legacy UD IDD → ikincil ekran → birincil ekran aynası |
| `--mirror` / `--no-mirror-fallback` | Doğrudan ayna / sanal-ikincil ekran yoksa hata ver |
| `--max-bitrate <kbps>` | Üst sınır, varsayılan 80000. Otomatik değer ≈ 0,08 bit/piksel (2560x1600@120 ≈ 39 Mbps) |
| `--fps <n>` / `--resolution <GxY>` | Kare hızı üst sınırı / sanal ekran çözünürlüğü |
| `--no-audio` | Ses gönderme; varsayılan çıkış değiştirilmez |
| `--no-pen` / `--no-touch` | S-Pen / dokunmatik girdisini Windows'a iletme |
| `--connect <ip[:port]>` | USB (AOA2) yerine TCP ile sabit adrese bağlan (geliştirme / test) |
| `--gui` | CableDeck.exe altında: `@cd {json}` durum satırları, stdin kapanınca çık |
| `--restore-audio` | Yarım kalan ses yönlendirmesini geri al ve çık |
| `-v` | Ayrıntılı log (`RUST_LOG` de geçerli) |

Otomasyon:
- Yarım saniyede bir USB aygıt listesi okunur; Android cihaz takılınca aksesuar moduna alınır.
  Açılışta zaten aksesuar modunda olan cihaz bir kez yeniden başlatılır (uygulama HELLO'dan başlar).
- Genişlet / Çoğalt Windows'a aittir (Win+P); host ekran düzenini değiştirmez. Çoğalt'ta sanal
  ekranın modu da değiştirilmez (laptop ekranını etkilerdi).
- Bağlantı koparsa (EOF, 5 sn ping yok, USB çıkarıldı) sanal monitör 15 sn bekletilir; cihaz bu
  sürede dönerse aynı monitör kullanılır, dönmezse kaldırılır.

Oturum açılışında arka planda başlatmak için: Görev Zamanlayıcı → "Oturum açıldığında" →
`cabledeck-host.exe`.
