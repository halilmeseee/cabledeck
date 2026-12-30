# CableDeck

Android telefon ve tabletleri USB kablosuyla Windows PC'ye **ikinci ekran + hoparlör** olarak
bağlar: **tak-çalıştır**, cihazda hiçbir ayar gerekmez. Windows motoru (`cabledeck-host`) cihazı
**Android Open Accessory v2 (AOA2)** moduna alır ve doğrudan USB bulk hattı üzerinden konuşur
(tethering, adb veya USB hata ayıklama yok). İmzalı bir sanal ekranı yakalar, GPU'da HEVC/H.264
olarak kodlar, sesi Opus ile sıkıştırır; cihazdaki uygulama donanım kod çözücüyle düşük
gecikmeli oynatır. S-Pen (basınç, eğim, havada imleç, silgi, yan tuş) ve çoklu dokunma Windows'a yerel kalem / dokunmatik girdisi
olarak iletilir.

Linux'ta (KDE Plasma / Wayland) aynı motor adb üzerinden çalışır: bkz. [Linux](#linux).

**Secure Boot uyumludur:** test imzası (`bcdedit /set testsigning on`) gerekmez. Çekirdek
sürücüleri (VDD, VB-Cable, UsbDk) üreticileri tarafından imzalıdır; AOA2 için yalnızca Windows'un
kendi `winusb.sys`'i kullanılır (bkz. [USB bağlantısı](#usb-bağlantısı-aoa2)).

## Sistem gereksinimleri

| | |
|---|---|
| İşletim sistemi | Windows 10 21H2+ / Windows 11, x64. Secure Boot açık olabilir |
| Sanal ekran | [Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver) (imzalı, MIT). Kurucuya gömülü |
| Ses (isteğe bağlı) | [VB-Audio Virtual Cable](https://vb-audio.com/Cable/). Kurucu indirir |
| Bağlantı | USB kablosu (AOA2). [UsbDk](https://github.com/daynix/UsbDk) (Red Hat imzalı, Apache-2.0) ve WinUSB paketi kurucuya gömülü |
| GPU | Intel Quick Sync, NVIDIA NVENC veya AMD AMF'li herhangi bir GPU. Yoksa CPU (x264) |
| Cihaz | Android 11+ (API 30) telefon / tablet, HEVC veya H.264 donanım kod çözücü |

## USB bağlantısı (AOA2)

1. Kablo takılınca `cabledeck-host` cihazı bulur (MTP / PTP / ADB arayüzü ya da bir Android
   üreticisinin USB VID'i) ve üç kontrol isteği gönderir: `0xC0/51` (AOA sürümü, ≥ 1), `0x40/52`
   × 6 ("CableDeck", "CableDeck", "CableDeck USB Display & Input", "1.1.0",
   `https://github.com/halilmeseee/cabledeck`, "0000000012345678") ve `0x40/53` (aksesuar modunu
   başlat). Telefonun MTP sürücüsü Windows'a aittir; isteği gönderebilmek için libusb'nin
   **UsbDk** arka ucu cihazı bir an devralır.
2. Cihaz `18D1:2D00` / `18D1:2D01` olarak yeniden bağlanır. `cabledeck-aoa.inf` buna Windows'un
   kendi WinUSB sürücüsünü bağlar (sürücü uyarısı çıkmaz); host aksesuar arayüzünün Bulk IN / Bulk
   OUT uç noktalarını açar.
3. Android'de CableDeck uygulaması `USB_ACCESSORY_ATTACHED` ile açılır ve HELLO gönderir; aynı
   ikili paket protokolü (HELLO, video, ses, `0x04` S-Pen / dokunmatik) bu bulk hattında çalışır.

`cabledeck-aoa.inf` Microsoft imzalı değildir: kurucu (Zadig / libwdi yöntemi) bu bilgisayarda bir
sertifika üretir, kataloğu bir kez imzalar, sertifikanın açık anahtarını `LocalMachineRoot` ve
`TrustedPublisher`'a ekler; özel anahtar yalnızca bellekte bulunur ve hemen atılır, başka hiçbir
şey imzalanamaz. Kaldırıcı paketi ve sertifikayı siler. Cihaz adı HELLO mesajındaki üretici + modelden gelir (ör. "Samsung
SM-X820"); boşsa "Android Cihaz" gösterilir.

Bağlantı koparsa sanal monitör 15 sn bekletilir: cihaz bu sürede dönerse aynı monitör kullanılır
ve Windows pencere düzeni bozulmaz. Monitörün EDID seri numarası sabittir; Windows ölçek ve
konum ayarını her bağlantıda hatırlar.

## Kodlayıcılar

`cabledeck-host` önce sanal ekranın çizileceği GPU'yu seçer (DXGI: etkin monitör çıkışları,
ayrılmış VRAM). Dizüstünde entegre GPU tercih edilir, harici GPU uykuda kalır; 5 GB ve üzeri
VRAM’li harici GPU zaten uyanık ve yükteyse NVENC’e geçilir (GTX 1650 gibi 4 GB kartlarda
Quick Sync’te kalınır). Yakalama NVIDIA GPU’sundaysa NVENC kareleri kopyasız (D3D11) alır. Her aday gerçek bir `avcodec_open2` denemesiyle test edilir:

| Sıra | Kodlayıcı | Donanım |
|---|---|---|
| 1 | `hevc_qsv` | Intel Quick Sync (iGPU), zero-copy D3D11 |
| 2 | `hevc_nvenc` | NVIDIA NVENC |
| 3 | `hevc_amf` | AMD AMF |
| 4 | `libx264` | CPU, H.264. Yalnızca tablet `h264` bildirirse |

Kareler 120 Hz'lik bir zamanlayıcıyla (frame pacer) gönderilir. Elle seçim:
`--encoder auto|qsv|nvenc|amf|x264` veya `CABLEDECK_ENCODER` ortam değişkeni.

## Ses aktarımı

"Ses Aktarımı" açıkken host, paylaşım başlamadan önce Windows'un varsayılan çıkışını (ör. Realtek
hoparlör) `%LOCALAPPDATA%\CableDeck\audio-restore.txt` dosyasına kaydeder ve varsayılanı sanal
hatta (VB-Cable "CABLE Input") alır. Paylaşım durunca, bağlantı kopunca veya uygulama kapanınca
eski cihaz `IPolicyConfig` ile hemen geri verilir. Host çökerse bir sonraki açılışta ya da
`cabledeck-host --restore-audio` ile geri alınır.

## Kurulum (hazır paket)

1. `CableDeck-Setup.exe`'ye çift tıklayın. Yönetici izni ister (UAC). **Kurulum Konumu**'nu
   seçin (varsayılan `C:\Program Files\CableDeck`, **Gözat...**), **Yüklenecek Bileşenler**
   kartındaki iki seçeneği açık bırakıp **Kurulumu Başlat**'a basın. Kurucu şunları yapar:
   - `CableDeck.exe` kontrol panelini, `cabledeck-host`'u, FFmpeg DLL'lerini ve APK'yı kopyalar;
     Başlat menüsü ve masaüstü kısayolu, "Uygulamalar ve özellikler" kaydı ekler.
   - *Sanal Ekran Sürücüsü (MttVDD):* gömülü, imzalı Virtual Display Driver'ı `pnputil` ile kurar, `Root\MttVDD` aygıtını
     **devre dışı** oluşturur: masaüstü düzeni paylaşım başlayana kadar değişmez.
   - `C:\VirtualDisplayDriver` klasörüne `BUILTIN\Users` için değiştirme izni verir ve
     `vdd_settings.xml`'e `1920x1080@60`, `1920x1200@120`, `2560x1600@120`, `2800x1752@120`
     modlarını yazar.
   - *Sanal Ses & Giriş Bileşenleri:* VB-Cable yoksa resmi siteden indirir, Authenticode
     imzasını doğrular ve sessizce kurur; S-Pen / dokunmatik için sürücü gerekmez (Windows
     sentetik işaretçi girdisi, 10 1809+, denetlenir).
   - *USB bağlantı sürücüleri (her zaman):* UsbDk (gömülü MSI; SHA256 sabitli, Red Hat imzası
     denetlenir) ve WinUSB AOA2 paketi (`pnputil /add-driver`).
2. Kurulum klasöründeki `CableDeck-Android.apk`'yı cihaza yükleyin.
3. Cihazı USB kablosuyla takın, **CableDeck**'i açın ve **Paylaşımı Başlat**'a basın. İlk
   bağlantıda Android "Bu USB aksesuarı için CableDeck açılsın mı?" diye sorar.

Sessiz kurulum: `CableDeck-Setup.exe /S [/D=C:\Yol] [/NOVDD] [/NOAUDIO] [/NODESKTOP]`
(çıkış kodu `3010` = yeniden başlatma gerekli). Kayıt dosyası: `%TEMP%\CableDeck-Setup.log`.
Kaldırma: **Ayarlar > Uygulamalar** veya `CableDeck-Uninstall.exe /uninstall [/S] [/REMOVEDRIVER]`.

## Kontrol paneli

`CableDeck.exe`: koyu arayüz (#0F172A), sol üstte CableDeck yazı logosu, sistem tepsisinde
simge (çift tık: pencereyi göster). Türkçe / İngilizce (varsayılan Türkçe).

- **Ana Ekran:** bağlı cihaz (HELLO'daki üretici + model, ör. "Samsung SM-X820"; boşsa "Android
  Cihaz") ve yeşil "Bağlı" durumu, yenileme hızı ve kodlayıcı GPU'su etiketi (Intel mavi, NVIDIA
  yeşil, AMD kırmızı; ör. "Intel UHD Graphics • iGPU"), **Paylaşımı Başlat / Durdur** ve tek
  satır durum bilgisi.
- **Ayarlar:**
  - *Yayın Özellikleri:* Çözünürlük (sanal ekran çözünürlüğü: 2800 × 1752, 2560 × 1600,
    1920 × 1200), Ses Aktarımı (kapanınca ses laptopa döner), S-Pen (basınç ve eğim), Dokunmatik
    (çoklu dokunma).

  Genişlet / Çoğalt seçimi Windows'a aittir (**Win+P**); CableDeck ekran düzenini değiştirmez.
  - *Uygulama & Kaynaklar:* Dil, GitHub deposu, Sorun bildir.
  - *Hakkında.*

Paylaşım sırasında değiştirilen ayar host yeniden başlatılarak uygulanır. Ayarlar
`%LOCALAPPDATA%\CableDeck\config.json`, host günlüğü aynı klasörde `cabledeck-host.log`.
Paylaşım durunca önce host kapanır (ses geri verilir), sonra sanal ekran devre dışı kalır.
Uygulama çökerse host da kapanır (job object); kalan sanal ekran ve ses yönlendirmesi bir sonraki
açılışta geri alınır.

Komut satırı:

```powershell
cabledeck-host.exe              # tablet bağlanınca yayın başlar
cabledeck-host.exe --self-test  # tablet olmadan: kodlayıcı + yakalama + ses testi
cabledeck-host.exe --help
```

## Linux

Denendiği sistem: CachyOS, KDE Plasma 6 (KWin, Wayland), PipeWire, RTX 4060 Laptop + Intel iGPU,
Samsung SM-X820. Hazır paket yoktur, kaynaktan derlenir.

**1. Derleme** (Arch / CachyOS paketleri ve [rustup](https://rustup.rs) ile kararlı Rust)

```bash
sudo pacman -S --needed base-devel ffmpeg pipewire wayland libglvnd libdrm libpulse android-tools \
    intel-media-driver gtk4 python-gobject    # Intel VA-API, kontrol paneli
cd host-windows
cargo build --release          # target/release/cabledeck-host
```

**2. İzinler** (bir kez; program taşınırsa yeniden)

```bash
target/release/cabledeck-host setup      # KWin'in sanal ekran izni, uinput denetimi
target/release/cabledeck-host selftest   # tablet olmadan kodlayıcı, yakalama, ses, uinput testi
```

`setup`, `~/.local/share/applications/com.halil.cabledeck.host.desktop` dosyasını yazar; geri almak
için `setup --remove`.

**3. Tablet:** Geliştirici seçeneklerinden **USB hata ayıklama**'yı açın, kabloyu takın ve
bilgisayara izin verin; `adb devices` cihazı `device` olarak göstermelidir. adb bağlantısını
dinleyen uygulama sürümü gerekir (1.1.0 APK'sı dinlemez). Kaynaktan, JDK 17 ve Android SDK ile:

```bash
cd client-android
sh ./gradlew assembleDebug
adb install -r app/build/outputs/apk/debug/app-debug.apk   # imzalı sürümün yanına kurulur
```

**4. Çalıştırma:** kontrol paneli (depo kökünden):

```bash
gui-linux/cabledeck              # Paylaşımı Başlat / Durdur, kodlayıcı, FPS, gecikme, Sorun Bildir
gui-linux/cabledeck --install    # uygulama menüsüne ekler (--uninstall kaldırır)
```

Pencere kapanınca paylaşım da durur. Panel olmadan, `host-windows` içinden:

```bash
target/release/cabledeck-host        # Ctrl+C ile durur
target/release/cabledeck-host diag   # başka bir terminalde: canlı durum, fps, gecikme, sorun tespiti
```

Tabletin çözünürlüğünde ve hızında bir sanal ekran açılır, ses "CableDeck" çıkışına geçer (durunca
eskisine döner), dokunma, kalem ve tablete bağlı fare / klavye bilgisayara iletilir. Tünel
kendiliğinden kurulur. Elle kurmak için:

```bash
adb forward tcp:27183 localabstract:cabledeck
target/release/cabledeck-host --connect 127.0.0.1:27183
```

| Seçenek | |
|---|---|
| `--encoder auto\|vaapi\|vaapi-h264\|nvenc\|nvenc-hevc\|x264` | `auto`: `hevc_vaapi` → `h264_vaapi` → `h264_nvenc` → `hevc_nvenc` → `libx264` |
| `--display mirror` | Sanal ekran yerine var olan ekranı yansıtır |
| `--transport aoa` | adb yerine AOA2 (USB hata ayıklama gerekmez) |

2800 × 1752 @ 120 Hz, `hevc_vaapi` (Intel iGPU, kopyasız), USB 2.0, sürekli hareketli görüntü: 120 fps,
yakalamadan çözülmüş kareye ortalama 22 ms, host bir çekirdeğin ~%12'si; NVIDIA GPU uykuda kalır.
Ekran duruyorsa kare gönderilmez.

## Kaynaktan derleme (Windows)

Gereksinimler: Rust (MSVC araç zinciri), Visual Studio Build Tools (C derleyicisi), JDK 17 ve
Android SDK (APK için). Kontrol paneli ve kurucu Windows'la gelen .NET Framework 4 `csc.exe` ile
derlenir.

```powershell
powershell -ExecutionPolicy Bypass -File host-windows\scripts\setup-deps.ps1   # FFmpeg shared build
powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1             # dist\CableDeck\
powershell -ExecutionPolicy Bypass -File scripts\package-release.ps1           # dist\CableDeck-Setup.exe + APK
```

APK, `UD_KEYSTORE`, `UD_KEYSTORE_PASSWORD`, `UD_KEY_ALIAS` ve `UD_KEY_PASSWORD` ile verilen
anahtarla imzalanır; verilmezse `%USERPROFILE%\.usb-display-suite\release.jks` yerel anahtarı bir
kez oluşturulur. Bu anahtar depoya girmez; yedekleyin. Sanal ekran sürücüsü `24.12.24` sürümüne
sabitlenmiştir ve SHA256 ile doğrulanır.

## Depo yapısı

```
host-windows/    cabledeck-host (Rust, Windows + Linux): bağlantı, yakalama, kodlama, ses, oturum
client-android/  Android istemci (Kotlin): MediaCodec çözme, A/V senkron, girdi
gui/             CableDeck.exe kontrol paneli (C# WinForms, .NET Framework 4)
installer/       CableDeck-Setup.exe (C# WinForms, .NET Framework 4)
common/          Kurucu ve kontrol panelinin ortak kodu (VddController, ProcessRunner)
driver-idd/      Legacy IddCx sürücüsü (sabit EDID; test imzası gerektirir)
docs/            Kablo protokolü (PROTOCOL.md)
scripts/         Windows derleme, APK derleme, paketleme
```

## Lisans

Kaynak kod [MIT](LICENSE) lisanslıdır. `CableDeck-Setup.exe` şunları içerir:

- GPLv3+ lisanslı FFmpeg paylaşımlı kütüphaneleri (`avcodec`, `avutil`, `swresample`; libx264 içerir).
  Sürüm: **FFmpeg n9.1-10-g918444b930-20261205**, derleme:
  [BtbN/FFmpeg-Builds `autobuild-2026-12-05-12-43`](https://github.com/BtbN/FFmpeg-Builds/releases/tag/autobuild-2026-12-05-12-43)
  (`ffmpeg-n9.1-10-g918444b930-win64-gpl-shared-9.1.zip`).
  Kaynak kod: [FFmpeg@918444b930](https://github.com/FFmpeg/FFmpeg/tree/918444b930d1a89176b21e131d013d26c53748c9),
  derleme betikleri: [BtbN/FFmpeg-Builds@autobuild-2026-12-05-12-43](https://github.com/BtbN/FFmpeg-Builds/tree/autobuild-2026-12-05-12-43).
  Kurulum klasöründe `FFmpeg-SOURCE.txt` ve `FFmpeg-LICENSE.txt` bulunur.
- MIT lisanslı, imzalı [Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver)

Bunlar kendi lisanslarına tabidir. VB-Audio Virtual Cable (bağış yazılımı) ve Android
platform-tools pakete gömülmez; kurucu bunları resmi kaynaklarından indirir.
