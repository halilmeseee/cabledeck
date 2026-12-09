// BrandGen: builds the CableDeck brand assets from the designer's artwork in assets\brand\source:
//   assets\icon\cabledeck.ico            app / window / tray / setup icon, 16..256 px. The "CD" tile
//                                        with transparent rounded corners; 16..32 px use a tighter
//                                        crop so the letters stay readable.
//   assets\icon\cabledeck-1024.png       preview of the icon
//   assets\brand\cabledeck-wordmark.png  the "CableDeck" wordmark on a transparent background,
//                                        cropped to the lettering, for the app and setup headers
//                                        (drawn over the #0F172A theme without a box around it).
// C# 5 / .NET Framework 4: built and run by tools\icon\build-icons.ps1.

using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;

static class BrandGen
{
    static readonly int[] IconSizes = { 16, 20, 24, 32, 40, 48, 64, 128, 256 };

    static int Main(string[] args)
    {
        var repo = args.Length > 0 ? args[0] : ".";
        var src = Path.Combine(repo, @"assets\brand\source");
        using (var icon = new Bitmap(Path.Combine(src, "cabledeck-icon.jpeg")))
        {
            WriteIcon(icon, Path.Combine(repo, @"assets\icon\cabledeck.ico"));
            using (var preview = Tile(icon, 1024, false)) preview.Save(Path.Combine(repo, @"assets\icon\cabledeck-1024.png"), ImageFormat.Png);
        }
        using (var logo = new Bitmap(Path.Combine(src, "cabledeck-wordmark.jpeg")))
        using (var mark = Wordmark(logo))
            mark.Save(Path.Combine(repo, @"assets\brand\cabledeck-wordmark.png"), ImageFormat.Png);
        return 0;
    }

    // The tile at `size` px with transparent rounded corners. `tight`: crop to the lettering.
    static Bitmap Tile(Bitmap art, int size, bool tight)
    {
        // The artwork's tile fills the image; its lettering sits around 47 % / 47 %.
        RectangleF crop = tight
            ? new RectangleF(art.Width * 0.12f, art.Height * 0.12f, art.Width * 0.70f, art.Height * 0.70f)
            : new RectangleF(art.Width * 0.006f, art.Height * 0.006f, art.Width * 0.988f, art.Height * 0.988f);
        var bmp = new Bitmap(size, size, PixelFormat.Format32bppArgb);
        using (var g = Graphics.FromImage(bmp))
        {
            g.Clear(Color.Transparent);
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.InterpolationMode = InterpolationMode.HighQualityBicubic;
            g.PixelOffsetMode = PixelOffsetMode.HighQuality;
            float r = size * (tight ? 0.16f : 0.12f);
            using (var path = Rounded(new RectangleF(0, 0, size, size), r))
            using (var scaled = new Bitmap(size, size, PixelFormat.Format32bppArgb))
            {
                using (var sg = Graphics.FromImage(scaled))
                {
                    sg.InterpolationMode = InterpolationMode.HighQualityBicubic;
                    sg.PixelOffsetMode = PixelOffsetMode.HighQuality;
                    using (var ia = new ImageAttributes())
                    {
                        ia.SetWrapMode(WrapMode.TileFlipXY);
                        sg.DrawImage(art, new Rectangle(0, 0, size, size), crop.X, crop.Y, crop.Width, crop.Height, GraphicsUnit.Pixel, ia);
                    }
                }
                using (var brush = new TextureBrush(scaled)) g.FillPath(brush, path);
            }
        }
        return bmp;
    }

    static GraphicsPath Rounded(RectangleF r, float radius)
    {
        var p = new GraphicsPath();
        float d = radius * 2;
        p.AddArc(r.X, r.Y, d, d, 180, 90);
        p.AddArc(r.Right - d, r.Y, d, d, 270, 90);
        p.AddArc(r.Right - d, r.Bottom - d, d, d, 0, 90);
        p.AddArc(r.X, r.Bottom - d, d, d, 90, 90);
        p.CloseFigure();
        return p;
    }

    // .ico: 32-bit DIB frames below 256 px (what System.Drawing.Icon / NotifyIcon can read),
    // PNG for 256 px.
    static void WriteIcon(Bitmap art, string path)
    {
        var frames = new List<byte[]>();
        foreach (var s in IconSizes)
            using (var tile = Tile(art, s, s <= 32))
            {
                if (s >= 256)
                {
                    using (var ms = new MemoryStream())
                    {
                        tile.Save(ms, ImageFormat.Png);
                        frames.Add(ms.ToArray());
                    }
                }
                else frames.Add(Dib(tile));
            }
        using (var w = new BinaryWriter(File.Create(path)))
        {
            w.Write((short)0); w.Write((short)1); w.Write((short)frames.Count);
            int offset = 6 + 16 * frames.Count;
            for (int i = 0; i < frames.Count; i++)
            {
                int s = IconSizes[i];
                w.Write((byte)(s >= 256 ? 0 : s)); w.Write((byte)(s >= 256 ? 0 : s));
                w.Write((byte)0); w.Write((byte)0);
                w.Write((short)1); w.Write((short)32);
                w.Write(frames[i].Length); w.Write(offset);
                offset += frames[i].Length;
            }
            foreach (var f in frames) w.Write(f);
        }
    }

    // BITMAPINFOHEADER (height doubled for the AND mask) + bottom-up BGRA rows + 1-bit AND mask.
    static byte[] Dib(Bitmap tile)
    {
        int s = tile.Width;
        var px = Read(tile);
        int maskStride = ((s + 31) / 32) * 4;
        using (var ms = new MemoryStream())
        using (var w = new BinaryWriter(ms))
        {
            w.Write(40); w.Write(s); w.Write(s * 2); w.Write((short)1); w.Write((short)32);
            w.Write(0); w.Write(s * s * 4); w.Write(0); w.Write(0); w.Write(0); w.Write(0);
            for (int y = s - 1; y >= 0; y--)
                for (int x = 0; x < s; x++) w.Write(px[y * s + x]);
            for (int y = s - 1; y >= 0; y--)
            {
                var row = new byte[maskStride];
                for (int x = 0; x < s; x++)
                    if (((px[y * s + x] >> 24) & 255) == 0) row[x / 8] |= (byte)(0x80 >> (x % 8));
                w.Write(row);
            }
            w.Flush();
            return ms.ToArray();
        }
    }

    // Separates the lettering from the dark background: alpha from the distance to the
    // background colour, colour un-mixed from it; then cropped to the lettering.
    static Bitmap Wordmark(Bitmap logo)
    {
        int w = logo.Width, h = logo.Height;
        var px = Read(logo);
        // Background: average of the border.
        long br = 0, bg = 0, bb = 0, n = 0;
        for (int x = 0; x < w; x += 4) { Acc(px[x], ref br, ref bg, ref bb); Acc(px[(h - 1) * w + x], ref br, ref bg, ref bb); n += 2; }
        for (int y = 0; y < h; y += 4) { Acc(px[y * w], ref br, ref bg, ref bb); Acc(px[y * w + w - 1], ref br, ref bg, ref bb); n += 2; }
        int R0 = (int)(br / n), G0 = (int)(bg / n), B0 = (int)(bb / n);
        const float Noise = 10f, Solid = 190f; // JPEG noise floor / distance of solid lettering
        var outPx = new int[w * h];
        int minX = w, minY = h, maxX = -1, maxY = -1;
        for (int i = 0; i < px.Length; i++)
        {
            int c = px[i];
            int r = (c >> 16) & 255, g = (c >> 8) & 255, b = c & 255;
            float dist = Math.Max(Math.Abs(r - R0), Math.Max(Math.Abs(g - G0), Math.Abs(b - B0)));
            float a = Math.Min(1f, Math.Max(0f, (dist - Noise) / (Solid - Noise)));
            if (a <= 0f) continue;
            int rr = Clamp(R0 + (r - R0) / a), gg = Clamp(G0 + (g - G0) / a), bbv = Clamp(B0 + (b - B0) / a);
            outPx[i] = ((int)Math.Round(a * 255) << 24) | (rr << 16) | (gg << 8) | bbv;
            if (a > 0.15f)
            {
                int x = i % w, y = i / w;
                if (x < minX) minX = x; if (x > maxX) maxX = x;
                if (y < minY) minY = y; if (y > maxY) maxY = y;
            }
        }
        const int Pad = 6;
        minX = Math.Max(0, minX - Pad); minY = Math.Max(0, minY - Pad);
        maxX = Math.Min(w - 1, maxX + Pad); maxY = Math.Min(h - 1, maxY + Pad);
        int cw = maxX - minX + 1, ch = maxY - minY + 1;
        var crop = new int[cw * ch];
        for (int y = 0; y < ch; y++) Array.Copy(outPx, (y + minY) * w + minX, crop, y * cw, cw);
        // 160 px tall: sharp at 2x of the ~30 px header size, light to embed.
        var full = Write(crop, cw, ch);
        int th = 160, tw = (int)Math.Round(cw * (double)th / ch);
        var result = new Bitmap(tw, th, PixelFormat.Format32bppArgb);
        using (var g = Graphics.FromImage(result))
        {
            g.InterpolationMode = InterpolationMode.HighQualityBicubic;
            g.PixelOffsetMode = PixelOffsetMode.HighQuality;
            g.CompositingMode = CompositingMode.SourceCopy;
            using (var ia = new ImageAttributes())
            {
                ia.SetWrapMode(WrapMode.TileFlipXY);
                g.DrawImage(full, new Rectangle(0, 0, tw, th), 0, 0, cw, ch, GraphicsUnit.Pixel, ia);
            }
        }
        full.Dispose();
        return result;
    }

    static void Acc(int c, ref long r, ref long g, ref long b) { r += (c >> 16) & 255; g += (c >> 8) & 255; b += c & 255; }
    static int Clamp(float v) { return v < 0 ? 0 : v > 255 ? 255 : (int)Math.Round(v); }

    static int[] Read(Bitmap b)
    {
        using (var c = new Bitmap(b.Width, b.Height, PixelFormat.Format32bppArgb))
        {
            using (var g = Graphics.FromImage(c)) g.DrawImage(b, 0, 0, b.Width, b.Height);
            var data = c.LockBits(new Rectangle(0, 0, c.Width, c.Height), ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
            var px = new int[c.Width * c.Height];
            Marshal.Copy(data.Scan0, px, 0, px.Length);
            c.UnlockBits(data);
            return px;
        }
    }

    static Bitmap Write(int[] px, int w, int h)
    {
        var b = new Bitmap(w, h, PixelFormat.Format32bppArgb);
        var data = b.LockBits(new Rectangle(0, 0, w, h), ImageLockMode.WriteOnly, PixelFormat.Format32bppArgb);
        Marshal.Copy(px, 0, data.Scan0, px.Length);
        b.UnlockBits(data);
        return b;
    }
}
