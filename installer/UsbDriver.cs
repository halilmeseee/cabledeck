// USB connection drivers for the AOA2 link (cabledeck-host's aoa.rs):
//
//   UsbDk (Red Hat, signed, Apache-2.0)  lets cabledeck-host send the three AOA "switch to
//       accessory mode" requests to a phone that Windows' MTP driver owns. The bundled MSI is
//       pinned by SHA256 at build time and its Authenticode signer checked again here. libusb
//       loads %SystemRoot%\System32\UsbDkHelper.dll only, so the helper is copied there when the
//       MSI did not put it there itself.
//   cabledeck-aoa.inf  binds the in-box winusb.sys to the accessory (18D1:2D00, 18D1:2D01 MI_00).
//       Windows installs a driver package only with a trusted catalog signature. As Zadig /
//       libwdi do: a certificate is created on this PC, signs cabledeck-aoa.cat once, and its
//       public half goes into LocalMachine Root + TrustedPublisher. The private key only ever
//       exists in memory (EphemeralKeySet) and is gone when setup ends, so nothing else can ever
//       be signed with it. No kernel code is added: the package only names winusb.sys.
//
// Uninstall removes the package and the certificate, and UsbDk when CableDeck installed it.
using System;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Security.Cryptography.Pkcs;
using System.Security.Cryptography.X509Certificates;
using Microsoft.Win32;

namespace CableDeckSetup
{
    static class UsbDriver
    {
        public const string CertSubject = "CN=CableDeck USB Accessory Driver (this PC only)";
        public const string InfName = "cabledeck-aoa.inf";
        public const string CatName = "cabledeck-aoa.cat";
        // Marker in the INF: finds our package among oem*.inf in %WINDIR%\INF.
        const string InfMarker = "CableDeck USB Accessory (AOA2)";
        const string UsbDkService = @"SYSTEM\CurrentControlSet\Services\UsbDk";
        const string HelperName = "UsbDkHelper.dll";
        // Kept in the uninstall key: what this setup added (and the uninstaller may take away).
        const string StateUsbDk = "UsbDkInstalledByCableDeck";
        const string StateHelper = "UsbDkHelperCopiedByCableDeck";

        public static bool UsbDkPresent()
        {
            using (var k = Registry.LocalMachine.OpenSubKey(UsbDkService)) return k != null;
        }

        static string UsbDkRuntimeDir()
        {
            return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "UsbDk Runtime Library");
        }

        static void SetState(string name)
        {
            using (var k = Registry.LocalMachine.CreateSubKey(Product.UninstallKey)) k.SetValue(name, 1, RegistryValueKind.DWord);
        }

        public static bool GetState(string name)
        {
            using (var k = Registry.LocalMachine.OpenSubKey(Product.UninstallKey))
                return k != null && (k.GetValue(name) as int? ?? 0) == 1;
        }

        // ---------------------------------------------------------------------------------- UsbDk

        // Returns true when Windows wants a reboot.
        public static bool InstallUsbDk(string dir, Log log)
        {
            bool reboot = false;
            if (UsbDkPresent())
            {
                log.Write("    UsbDk already installed.");
            }
            else
            {
                var target = Path.Combine(dir, @"drivers\usbdk");
                Payload.Extract("usbdk/", target);
                var msi = Directory.GetFiles(target, "*.msi").First();
                Util.RequireSignature(msi, "Red Hat");
                string output;
                int rc = Util.Run(Util.System32("msiexec.exe"), "/i \"" + msi + "\" /qn /norestart", log, out output, 300000);
                if (rc == 3010 || rc == 1641) reboot = true;
                else if (rc != 0) throw new Exception("UsbDk kurulamadı (msiexec " + rc + ")");
                SetState(StateUsbDk);
                log.Write("    UsbDk installed.");
            }
            var sysHelper = Util.System32(HelperName);
            if (!File.Exists(sysHelper))
            {
                var src = Path.Combine(UsbDkRuntimeDir(), HelperName);
                if (!File.Exists(src)) throw new Exception(HelperName + " bulunamadı (" + src + ")");
                Util.RequireSignature(src, "Red Hat");
                File.Copy(src, sysHelper);
                SetState(StateHelper);
                log.Write("    " + HelperName + " -> " + sysHelper);
            }
            return reboot;
        }

        public static void RemoveUsbDk(string dir, bool installedByUs, bool helperCopied, Log log)
        {
            if (helperCopied)
            {
                try { File.Delete(Util.System32(HelperName)); log.Write("Removed " + HelperName + " from System32"); }
                catch (Exception e) { log.Write("WARNING: " + e.Message); }
            }
            if (!installedByUs) return;
            var msi = Directory.Exists(Path.Combine(dir, @"drivers\usbdk"))
                ? Directory.GetFiles(Path.Combine(dir, @"drivers\usbdk"), "*.msi").FirstOrDefault() : null;
            if (msi == null) { log.Write("UsbDk MSI not found; UsbDk kept."); return; }
            string output;
            int rc = Util.Run(Util.System32("msiexec.exe"), "/x \"" + msi + "\" /qn /norestart", log, out output, 300000);
            log.Write("UsbDk uninstall: msiexec " + rc);
        }

        // ------------------------------------------------------------- WinUSB package for AOA2

        public static bool InstallAoaWinUsb(string dir, Log log)
        {
            var target = Path.Combine(dir, @"drivers\aoa");
            Payload.Extract("aoa/", target);
            var inf = Path.Combine(target, InfName);
            var cat = Path.Combine(target, CatName);
            if (!File.Exists(inf) || !File.Exists(cat)) throw new InvalidDataException(InfName + " / " + CatName + " missing from the package");

            // A package from an earlier install was signed by that install's certificate.
            RemoveAoaPackages(log);
            RemoveCertificates(log);

            var publicCert = SignCatalog(cat);
            AddCertificate(StoreName.Root, publicCert);
            AddCertificate(StoreName.TrustedPublisher, publicCert);
            log.Write("    " + CatName + " signed by a certificate made on this PC (" + publicCert.Thumbprint + "); private key discarded.");

            string output;
            // 0 ok, 259 staged (no accessory connected yet), 3010 reboot needed.
            int rc = Util.Run(Util.System32("pnputil.exe"), "/add-driver \"" + inf + "\" /install", log, out output);
            if (rc != 0 && rc != 259 && rc != 3010) throw new Exception("pnputil /add-driver " + InfName + " (" + rc + ")");
            log.Write("    WinUSB bound to Android accessory mode (18D1:2D00 / 2D01).");
            return rc == 3010;
        }

        // Signs the (unsigned, makecat-built) catalog in place; returns the public certificate.
        static X509Certificate2 SignCatalog(string cat)
        {
            using (var rsa = new RSACng(3072))
            {
                var req = new CertificateRequest(CertSubject, rsa, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1);
                req.CertificateExtensions.Add(new X509BasicConstraintsExtension(false, false, 0, true));
                req.CertificateExtensions.Add(new X509KeyUsageExtension(X509KeyUsageFlags.DigitalSignature, true));
                // Code signing only: the certificate can vouch for nothing else (no TLS, no e-mail).
                req.CertificateExtensions.Add(new X509EnhancedKeyUsageExtension(new OidCollection { new Oid("1.3.6.1.5.5.7.3.3") }, true));
                req.CertificateExtensions.Add(new X509SubjectKeyIdentifierExtension(req.PublicKey, false));
                using (var made = req.CreateSelfSigned(DateTimeOffset.UtcNow.AddDays(-1), DateTimeOffset.UtcNow.AddYears(30)))
                {
                    // In-memory key only: never written to a key container on disk.
                    var pfx = made.Export(X509ContentType.Pfx);
                    try
                    {
                        using (var signing = new X509Certificate2(pfx, (string)null, X509KeyStorageFlags.EphemeralKeySet))
                        {
                            var cms = new SignedCms();
                            cms.Decode(File.ReadAllBytes(cat));
                            var signer = new CmsSigner(SubjectIdentifierType.IssuerAndSerialNumber, signing)
                            {
                                DigestAlgorithm = new Oid("2.16.840.1.101.3.4.2.1"), // SHA-256
                                IncludeOption = X509IncludeOption.EndCertOnly,
                            };
                            cms.ComputeSignature(signer, true);
                            File.WriteAllBytes(cat, cms.Encode());
                            return new X509Certificate2(signing.RawData);
                        }
                    }
                    finally { Array.Clear(pfx, 0, pfx.Length); }
                }
            }
        }

        static void AddCertificate(StoreName name, X509Certificate2 cert)
        {
            var store = new X509Store(name, StoreLocation.LocalMachine);
            try
            {
                store.Open(OpenFlags.ReadWrite);
                store.Add(cert);
            }
            finally { store.Close(); }
        }

        public static void RemoveCertificates(Log log)
        {
            foreach (var name in new[] { StoreName.Root, StoreName.TrustedPublisher })
            {
                var store = new X509Store(name, StoreLocation.LocalMachine);
                try
                {
                    store.Open(OpenFlags.ReadWrite);
                    foreach (var c in store.Certificates.Cast<X509Certificate2>().Where(c => c.Subject == CertSubject).ToList())
                    {
                        store.Remove(c);
                        log.Write("    Removed certificate " + c.Thumbprint + " from LocalMachine\\" + name);
                    }
                }
                catch (Exception e) { log.Write("    WARNING: " + name + ": " + e.Message); }
                finally { store.Close(); }
            }
        }

        public static void RemoveAoaPackages(Log log)
        {
            var infDir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows), "INF");
            foreach (var oem in Directory.GetFiles(infDir, "oem*.inf"))
            {
                string text;
                try { text = File.ReadAllText(oem); } catch { continue; }
                if (text.IndexOf(InfMarker, StringComparison.Ordinal) < 0) continue;
                string output;
                Util.Run(Util.System32("pnputil.exe"), "/delete-driver " + Path.GetFileName(oem) + " /uninstall /force", log, out output);
            }
        }
    }
}
