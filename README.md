# FlashDrop

High-speed, zero-cloud **two-way local Wi-Fi file transfer** between your **iPhone** and **Windows PC**.

- **iPhone -> PC**: Open FlashDrop, tap **Photos & Videos** or **Files & PDFs**, pick your items, and FlashDrop streams raw binary data across **4 parallel TCP lanes** (with 4 MB chunk striping for large videos and pipelined persistent streams for photos/documents) directly to `%USERPROFILE%\Downloads\FlashDrop`.
- **PC -> iPhone**: Drop files onto the PC dashboard (or drag them onto `pc-receiver\send-to-iphone.bat`), and your iPhone pulls them over Wi-Fi straight into `Files -> On My iPhone -> FlashDrop` (with 1-tap or automatic saving to Photos).
- **Auto-Discovery**: Uses mDNS (`_flashdrop._tcp`), saved endpoint fast-ping, parallel `/24` LAN probing, and QR pairing.

---

## 1. Run the Windows PC Receiver (Works Right Now)

Double-click **`pc-receiver\run-flashdrop.bat`** (or run the prebuilt binary):

```powershell
.\pc-receiver\target\release\flashdrop-pc.exe
```

This starts:
- **FlashStream TCP Engine** on port `47891`
- **Live PC Dashboard + Mobile Web Fallback** on `http://127.0.0.1:47890`
- **mDNS Responder** (`_flashdrop._tcp.local.`)

If Windows Firewall asks to allow access on your **Private** Wi-Fi network, allow it — or run `pc-receiver\firewall-setup.ps1` in an elevated PowerShell prompt.

> **Instant Bonus**: While you build/sideload the `.ipa`, scanning the QR code on the PC dashboard with your iPhone Camera opens the built-in mobile web uploader/downloader immediately!

---

## 2. Build & Sideload the Native iPhone App (`FlashDrop.ipa`)

Because Windows cannot natively run Apple's `xcodebuild`, this repo includes a ready-to-run GitHub Actions workflow (`.github/workflows/build-ipa.yml`) that compiles an unsigned `FlashDrop.ipa` on Apple hardware for free:

1. Push this `flashdrop` folder to a GitHub repository.
2. Open the **Actions** tab -> **Build Unsigned iOS IPA** -> click **Run workflow** (or push to `main`).
3. Download the **`FlashDrop-unsigned-ipa`** artifact and extract `FlashDrop.ipa`.
4. Sideload `FlashDrop.ipa` onto your iPhone from Windows using **Sideloadly**, **AltStore**, or **SideStore**.
   - On first launch on iPhone, trust your developer profile in **Settings -> General -> VPN & Device Management**, and allow **Local Network** permission when prompted.

*(If you have access to a Mac with Xcode, you can also open `ios-app\FlashDrop.xcodeproj` directly and click **Run** to install onto your iPhone.)*
