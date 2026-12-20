<#
.SYNOPSIS
  Takes real screenshots of the SefaVoice window for the README (Turkish and English).

.DESCRIPTION
  Runs on a GitHub-hosted Windows runner (.github/workflows/screenshots.yml) under the default
  `pwsh`. No modules; Win32 through Add-Type only. For each language:

    1. A throwaway profile: APPDATA of the child process points to a new temp folder, so the
       settings file, logs and the identity (secrets.bin) are new and are deleted with the
       runner. The settings file is written before the start with only the UI language:
         version = 1
         [ui]
         language = "Tr" | "En"
       (schema: sv-core/src/settings.rs UiSettings.language, stored names "Auto"/"Tr"/"En";
       location: sv-platform/src/settings_store.rs, %APPDATA%\SefaVoice\settings.toml.)
    2. Starts the exe, waits for its window, moves it to the top-left corner (topmost), and
       captures ONLY that window: PrintWindow(PW_RENDERFULLCONTENT) first, the screen
       rectangle of the window (BitBlt) if that image is blank.
    3. Screens: 01 Call tab as first opened (not paired: "Pair with your sibling"),
       02 the "same home or apart?" question after one of the two big buttons,
       03 the Settings tab, 04..11 Settings scrolled one page-sized step at a time
       (shortcuts / push-to-talk, general / language, connection / stay ready, the collapsed
       Advanced header) until the page stops changing or ScrollMaxShots is reached.
       Navigation uses OS-level mouse input at positions from $Layout below.
    4. Stops the process (single-instance app: the next pass must be a new process).

  PRIVACY: no button that creates an invite, joins, dials or lists audio devices is ever
  pressed; the Advanced section (addresses) is never opened; no text is typed. The only
  full-screen image is a diagnostic one, taken only when the window never appeared (runner
  desktop). The app log of the throwaway profile is copied for diagnosis (the app never logs
  codes, keys or addresses; the identity is the runner's throwaway one).

  Dark pass (CI only): after the language passes, the current user's app theme of the
  throwaway runner is set to dark (HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\
  Personalize, AppsUseLightTheme = 0; created when missing), one more Turkish pass takes
  dark-01-call, dark-02-wizard-place, dark-03-settings and dark-04-settings-scrolled, and the
  previous value is restored in a `finally` (removed again when it did not exist). The script
  touches the registry ONLY when $env:GITHUB_ACTIONS is 'true'; elsewhere the dark pass is
  skipped with a message. No other system setting is changed. The app follows the system
  theme through winit (uxtheme ShouldAppsUseDarkMode, read when the window is created).

  Exit code: 1 if the window never appeared in a pass (or nothing was captured), else 0.
  Navigation that did not reach a screen is a warning, not a failure.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)] [string] $Exe,
    [Parameter(Mandatory = $true)] [string] $OutDir,
    [string[]] $Languages = @('Tr', 'En'),
    # Passed to the child as SEFAVOICE_RENDERER when not empty. The Windows build uses wgpu
    # only for `wgpu`; any other value keeps glow (sv-app/src/vm/caps.rs `renderer`, T020).
    [string] $RendererEnv = '',
    [int] $WindowTimeoutSec = 90
)

Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'

# =====================================================================================
# Coordinate / timing table. All positions are LOGICAL points (= pixels at 100 % scaling)
# relative to the top-left corner of the window's client area (inside the title bar).
# The script multiplies them by the window DPI / 96. Window inner size: 600 x 680
# (sv-app/src/vm/look.rs WINDOW_SIZE). Adjust here after looking at the pictures.
# =====================================================================================
$Layout = [ordered]@{
    # Seconds to wait for the first non-blank paint after the window appears.
    FirstPaintWaitSec = 20
    # Wait after each input before capturing (egui animations, repaint).
    SettleMs          = 1200
    # A capture whose most common colour (4-bit quantised) covers more than this share of
    # the pixels is "mostly one colour" (blank / black / white).
    BlankDominant     = 0.985
    # A navigation step counts as done when more than this share of pixels changed.
    ChangedShare      = 0.01

    # Screen 02: Call tab, not paired (T021 layout, sv-app/src/vm/look.rs): glass tab
    # selector at the top (0..70), large title "Pair with your sibling" (~78..115), one hint
    # line (~121..141), then ONE rounded group of two list rows, each ~62 high: "I will
    # invite" (~157..219) and "I got an invite" (~219..281), then the blue link "Already
    # paired, call my sibling" (~297+, 44 high). Clicks go DOWN the row column and stop at
    # the first click that changes the page. Either row only opens the "same home or apart?"
    # question (vm/wizard.rs Wizard::choose: UI state only, no network, no code).
    # ChooseYTo MUST stay above the link (it would start the call flow): 264 leaves ~33 pt
    # even with the rows ending at ~281; a second hint line (+20) moves the link further down.
    ChooseX           = 220
    ChooseYFrom       = 166
    ChooseYTo         = 264
    ChooseYStep       = 12

    # Screen 03: the glass tab selector, centred at the top (vm/look.rs selector_tabs: in a
    # 600 pt window "Call"/"Gorusme" is x 175..299, "Settings"/"Ayarlar" x 301..425, both
    # y 16..60). Clicks go right along the row until the page changes (clicking the already
    # selected Call tab changes nothing). A test in look.rs checks these numbers.
    TabY              = 38
    TabXFrom          = 200
    TabXTo            = 420
    TabXStep          = 18

    # Screens 04, 05, ...: Settings scrolled down one page-sized step at a time. Settings
    # order (ui.rs settings_page): title, Sound (devices, outgoing voice quality, microphone
    # test) -> Shortcuts (push-to-talk) -> General (language, tray, autostart) -> Connection
    # (outside address, stay ready) -> Advanced (collapsing row, default_open(false); never
    # clicked). The page scrolls between the top bar and the privacy line at the bottom; the
    # scroll bar is at the right window edge.
    # egui turns one wheel notch into 40 points and spreads it over the next frames (~0.1 s);
    # a frame in which the pointer is NOT over the scroll area drops that frame's share. So
    # the cursor is moved into the page with a real mouse move, the notches are sent one by
    # one with a pause, and the cursor stays there ScrollHoldMs before it is parked.
    # Visible page ~ 680 - 70 (top bar) - 40 (privacy line) = ~570 pt; 12 notches = 480 pt
    # keeps some overlap.
    ScrollX           = 300
    ScrollY           = 420
    # Second point, tried when a step changed nothing (right edge, over the scroll bar).
    ScrollAltX        = 588
    ScrollAltY        = 400
    ScrollPageNotches = 12
    ScrollNotchMs     = 250
    ScrollHoldMs      = 900
    # At most this many scrolled Settings pictures per language (04 .. 11).
    ScrollMaxShots    = 8
}

# ------------------------------------------------------------------------------------
# Output and logging
# ------------------------------------------------------------------------------------
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDir = (Resolve-Path -LiteralPath $OutDir).Path
$script:LogPath = Join-Path $OutDir 'capture-log.txt'
Set-Content -LiteralPath $script:LogPath -Value '' -Encoding utf8

function Log([string] $Message) {
    $line = '{0:HH:mm:ss.fff} {1}' -f (Get-Date), $Message
    Write-Host $line
    Add-Content -LiteralPath $script:LogPath -Value $line -Encoding utf8
}
function Warn([string] $Message) {
    Log "WARNING: $Message"
    Write-Host "::warning title=screenshots::$Message"
}
function Fail([string] $Message) {
    Log "ERROR: $Message"
    Write-Host "::error title=screenshots::$Message"
}

Log "capture.ps1 start | pwsh $($PSVersionTable.PSVersion) | $([System.Runtime.InteropServices.RuntimeInformation]::OSDescription)"
Log "interactive=$([Environment]::UserInteractive) session=$((Get-Process -Id $PID).SessionId)"
Log ("layout: " + (($Layout.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value -join ',')" }) -join ' '))

# ------------------------------------------------------------------------------------
# Win32 helper (capture, PNG writer, input, window geometry)
# ------------------------------------------------------------------------------------
$helper = @'
using System;
using System.Collections.Generic;
using System.IO;
using System.IO.Compression;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public sealed class SvImage {
    public int W;
    public int H;
    public byte[] Px; // BGRA, top-down, stride W*4
}

public sealed class SvGeo {
    public int WinL, WinT, WinR, WinB;
    public int FrameL, FrameT, FrameR, FrameB;
    public int ClientX, ClientY, ClientW, ClientH;
    public uint Dpi;
    public double Scale;
    public int ScreenW, ScreenH;
    public override string ToString() {
        return string.Format(
            "windowRect=({0},{1})-({2},{3}) frame=({4},{5})-({6},{7}) {8}x{9} client=({10},{11}) {12}x{13} dpi={14} scale={15:0.00} screen={16}x{17}",
            WinL, WinT, WinR, WinB, FrameL, FrameT, FrameR, FrameB, FrameR - FrameL, FrameB - FrameT,
            ClientX, ClientY, ClientW, ClientH, Dpi, Scale, ScreenW, ScreenH);
    }
}

public static class SvShot {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] struct BITMAPINFOHEADER {
        public uint biSize; public int biWidth; public int biHeight; public ushort biPlanes; public ushort biBitCount;
        public uint biCompression; public uint biSizeImage; public int biXPelsPerMeter; public int biYPelsPerMeter;
        public uint biClrUsed; public uint biClrImportant;
    }
    [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx; public int dy; public uint mouseData; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT { public ushort wVk; public ushort wScan; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Explicit)] struct INPUTUNION { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; }
    [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public INPUTUNION u; }
    delegate bool EnumWindowsProc(IntPtr h, IntPtr l);

    [DllImport("user32.dll")] static extern bool EnumWindows(EnumWindowsProc cb, IntPtr l);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr h, ref POINT p);
    [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr h, int attr, out RECT r, int size);
    [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr h);
    [DllImport("user32.dll", SetLastError = true)] static extern bool SetProcessDpiAwarenessContext(IntPtr v);
    [DllImport("user32.dll")] static extern IntPtr GetThreadDpiAwarenessContext();
    [DllImport("user32.dll")] static extern int GetAwarenessFromDpiAwarenessContext(IntPtr c);
    [DllImport("user32.dll")] static extern int GetSystemMetrics(int i);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] static extern bool ShowWindow(IntPtr h, int cmd);
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] static extern bool BringWindowToTop(IntPtr h);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern bool AttachThreadInput(uint a, uint b, bool attach);
    [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint n, INPUT[] inputs, int size);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
    [DllImport("user32.dll")] static extern IntPtr GetDC(IntPtr h);
    [DllImport("user32.dll")] static extern int ReleaseDC(IntPtr h, IntPtr dc);
    [DllImport("gdi32.dll")] static extern IntPtr CreateCompatibleDC(IntPtr dc);
    [DllImport("gdi32.dll")] static extern bool DeleteDC(IntPtr dc);
    [DllImport("gdi32.dll")] static extern IntPtr SelectObject(IntPtr dc, IntPtr o);
    [DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr o);
    [DllImport("gdi32.dll")] static extern bool GdiFlush();
    [DllImport("gdi32.dll")] static extern IntPtr CreateDIBSection(IntPtr dc, ref BITMAPINFOHEADER bi, uint usage, out IntPtr bits, IntPtr sec, uint off);
    [DllImport("gdi32.dll")] static extern bool BitBlt(IntPtr dst, int x, int y, int w, int h, IntPtr src, int sx, int sy, uint rop);

    static readonly int InputSize = Marshal.SizeOf(typeof(INPUT));

    // ---- DPI ----
    public static string DpiSetup() {
        string r;
        try {
            bool ok = SetProcessDpiAwarenessContext(new IntPtr(-4)); // PER_MONITOR_AWARE_V2
            r = "SetProcessDpiAwarenessContext(PerMonitorV2)=" + ok + (ok ? "" : " lastError=" + Marshal.GetLastWin32Error());
        } catch (Exception e) { r = "SetProcessDpiAwarenessContext failed: " + e.Message; }
        try { r += " threadAwareness=" + GetAwarenessFromDpiAwarenessContext(GetThreadDpiAwarenessContext()) + " (0=unaware 1=system 2=per-monitor)"; } catch { }
        return r;
    }

    // ---- windows ----
    public static string Title(IntPtr h) { var s = new StringBuilder(256); GetWindowTextW(h, s, 256); return s.ToString(); }
    public static string ClassOf(IntPtr h) { var s = new StringBuilder(256); GetClassNameW(h, s, 256); return s.ToString(); }

    public static List<IntPtr> TopWindowsOf(uint pid) {
        var list = new List<IntPtr>();
        EnumWindows(delegate (IntPtr h, IntPtr l) {
            uint p; GetWindowThreadProcessId(h, out p);
            if (p == pid) list.Add(h);
            return true;
        }, IntPtr.Zero);
        return list;
    }

    public static string Describe(IntPtr h) {
        RECT r; GetWindowRect(h, out r);
        return string.Format("hwnd=0x{0:X} class='{1}' title='{2}' visible={3} iconic={4} rect=({5},{6})-({7},{8})",
            h.ToInt64(), ClassOf(h), Title(h), IsWindowVisible(h), IsIconic(h), r.Left, r.Top, r.Right, r.Bottom);
    }

    // The visible top-level window titled `title`; otherwise the largest visible one (>= 200x200).
    public static IntPtr FindAppWindow(uint pid, string title) {
        IntPtr best = IntPtr.Zero; long bestArea = 0;
        foreach (var h in TopWindowsOf(pid)) {
            if (!IsWindowVisible(h)) continue;
            RECT r; if (!GetWindowRect(h, out r)) continue;
            long w = r.Right - r.Left, hh = r.Bottom - r.Top;
            if (w < 200 || hh < 200) continue;
            if (Title(h) == title) return h;
            if (w * hh > bestArea) { bestArea = w * hh; best = h; }
        }
        return best;
    }

    public static SvGeo Geo(IntPtr h) {
        var g = new SvGeo();
        RECT w; GetWindowRect(h, out w);
        g.WinL = w.Left; g.WinT = w.Top; g.WinR = w.Right; g.WinB = w.Bottom;
        RECT f;
        if (DwmGetWindowAttribute(h, 9 /* DWMWA_EXTENDED_FRAME_BOUNDS */, out f, Marshal.SizeOf(typeof(RECT))) != 0) f = w;
        g.FrameL = f.Left; g.FrameT = f.Top; g.FrameR = f.Right; g.FrameB = f.Bottom;
        RECT c; GetClientRect(h, out c);
        var p = new POINT(); ClientToScreen(h, ref p);
        g.ClientX = p.X; g.ClientY = p.Y; g.ClientW = c.Right - c.Left; g.ClientH = c.Bottom - c.Top;
        g.Dpi = GetDpiForWindow(h);
        g.Scale = g.Dpi == 0 ? 1.0 : g.Dpi / 96.0;
        g.ScreenW = GetSystemMetrics(0); g.ScreenH = GetSystemMetrics(1);
        return g;
    }

    // Topmost, visible frame at the screen's top-left corner (taskbar stays below it).
    public static void PlaceTopLeft(IntPtr h) {
        const uint NOSIZE = 0x1, SHOWWINDOW = 0x40;
        IntPtr TOPMOST = new IntPtr(-1);
        ShowWindow(h, 9 /* SW_RESTORE */);
        SetWindowPos(h, TOPMOST, 0, 0, 0, 0, NOSIZE | SHOWWINDOW);
        Thread.Sleep(200);
        var g = Geo(h);
        SetWindowPos(h, TOPMOST, g.WinL - g.FrameL, g.WinT - g.FrameT, 0, 0, NOSIZE | SHOWWINDOW);
        Thread.Sleep(200);
    }

    public static bool ForceForeground(IntPtr h) {
        if (GetForegroundWindow() == h) return true;
        ShowWindow(h, 9);
        IntPtr fg = GetForegroundWindow();
        uint dummy;
        uint fgThread = fg == IntPtr.Zero ? 0 : GetWindowThreadProcessId(fg, out dummy);
        uint me = GetCurrentThreadId();
        bool attached = fgThread != 0 && fgThread != me && AttachThreadInput(me, fgThread, true);
        SetForegroundWindow(h); BringWindowToTop(h);
        if (attached) AttachThreadInput(me, fgThread, false);
        Thread.Sleep(150);
        if (GetForegroundWindow() == h) return true;
        // Fallback: an ALT tap (goes to the current foreground window, not ours) unlocks
        // SetForegroundWindow for this process.
        var a = new INPUT[2];
        a[0].type = 1; a[0].u.ki.wVk = 0x12;
        a[1].type = 1; a[1].u.ki.wVk = 0x12; a[1].u.ki.dwFlags = 2;
        SendInput(2, a, InputSize);
        SetForegroundWindow(h); BringWindowToTop(h);
        Thread.Sleep(150);
        return GetForegroundWindow() == h;
    }

    // ---- input ----
    public static void Park(int x, int y) { SetCursorPos(x, y); }

    public static string Click(int x, int y) {
        SetCursorPos(x, y); Thread.Sleep(100);
        var down = new INPUT[1]; down[0].type = 0; down[0].u.mi.dwFlags = 0x0002;
        var up = new INPUT[1]; up[0].type = 0; up[0].u.mi.dwFlags = 0x0004;
        uint n = SendInput(1, down, InputSize); int e1 = Marshal.GetLastWin32Error();
        Thread.Sleep(70);
        n += SendInput(1, up, InputSize); int e2 = Marshal.GetLastWin32Error();
        return "sent=" + n + "/2" + (n == 2 ? "" : " lastError=" + e1 + "," + e2);
    }

    // Cursor to (x, y), then two small real relative moves (MOUSEEVENTF_MOVE), so the window
    // gets WM_MOUSEMOVE and egui has a hover position before the wheel arrives.
    public static uint Hover(int x, int y) {
        SetCursorPos(x, y); Thread.Sleep(60);
        uint n = 0;
        foreach (int d in new int[] { 1, -1 }) {
            var m = new INPUT[1]; m[0].type = 0; m[0].u.mi.dwFlags = 0x0001; m[0].u.mi.dx = d; m[0].u.mi.dy = 0;
            n += SendInput(1, m, InputSize);
            Thread.Sleep(60);
        }
        SetCursorPos(x, y); Thread.Sleep(100);
        return n;
    }

    // `notches` > 0 scrolls down, < 0 up; one notch per SendInput, `pauseMs` after each.
    public static string Wheel(int x, int y, int notches, int pauseMs) {
        uint moved = Hover(x, y);
        int count = Math.Abs(notches);
        int data = notches > 0 ? -120 : 120;
        uint n = 0;
        for (int i = 0; i < count; i++) {
            var w = new INPUT[1]; w[0].type = 0; w[0].u.mi.dwFlags = 0x0800; w[0].u.mi.mouseData = unchecked((uint)data);
            n += SendInput(1, w, InputSize);
            Thread.Sleep(pauseMs);
        }
        return "hoverMoves=" + moved + "/2 sent=" + n + "/" + count + (n == count ? "" : " lastError=" + Marshal.GetLastWin32Error());
    }

    // ---- capture ----
    static SvImage Grab(int w, int h, Func<IntPtr, IntPtr, bool> draw, out bool drew) {
        drew = false;
        if (w <= 0 || h <= 0) return null;
        IntPtr screen = GetDC(IntPtr.Zero);
        IntPtr mem = CreateCompatibleDC(screen);
        var bi = new BITMAPINFOHEADER();
        bi.biSize = 40; bi.biWidth = w; bi.biHeight = -h; bi.biPlanes = 1; bi.biBitCount = 32; bi.biCompression = 0;
        IntPtr bits;
        IntPtr dib = CreateDIBSection(screen, ref bi, 0, out bits, IntPtr.Zero, 0);
        if (dib == IntPtr.Zero) { DeleteDC(mem); ReleaseDC(IntPtr.Zero, screen); return null; }
        IntPtr old = SelectObject(mem, dib);
        try {
            drew = draw(mem, screen);
            GdiFlush();
            var img = new SvImage(); img.W = w; img.H = h; img.Px = new byte[w * h * 4];
            Marshal.Copy(bits, img.Px, 0, img.Px.Length);
            return img;
        } finally {
            SelectObject(mem, old); DeleteObject(dib); DeleteDC(mem); ReleaseDC(IntPtr.Zero, screen);
        }
    }

    // PrintWindow(PW_RENDERFULLCONTENT) of the whole window rectangle, cropped to the visible
    // frame (DWM extended frame bounds; drops the invisible resize borders).
    public static SvImage PrintWindowFrame(IntPtr h, out bool ok) {
        var g = Geo(h);
        var full = Grab(g.WinR - g.WinL, g.WinB - g.WinT, (mem, scr) => PrintWindow(h, mem, 2), out ok);
        return Crop(full, g.FrameL - g.WinL, g.FrameT - g.WinT, g.FrameR - g.FrameL, g.FrameB - g.FrameT);
    }

    // Screen pixels of a rectangle (BitBlt SRCCOPY | CAPTUREBLT).
    public static SvImage ScreenRect(int x, int y, int w, int h, out bool ok) {
        return Grab(w, h, (mem, scr) => BitBlt(mem, 0, 0, w, h, scr, x, y, 0x00CC0020 | 0x40000000), out ok);
    }

    public static SvImage FullScreen(out bool ok) {
        return ScreenRect(0, 0, GetSystemMetrics(0), GetSystemMetrics(1), out ok);
    }

    public static SvImage Crop(SvImage s, int x, int y, int w, int h) {
        if (s == null) return null;
        if (x < 0) { w += x; x = 0; }
        if (y < 0) { h += y; y = 0; }
        if (x + w > s.W) w = s.W - x;
        if (y + h > s.H) h = s.H - y;
        if (w <= 0 || h <= 0) return null;
        var o = new SvImage(); o.W = w; o.H = h; o.Px = new byte[w * h * 4];
        for (int r = 0; r < h; r++) Buffer.BlockCopy(s.Px, ((y + r) * s.W + x) * 4, o.Px, r * w * 4, w * 4);
        return o;
    }

    // [dominant colour share, distinct colours (of 4096), mean luma 0..255]
    public static double[] Stats(SvImage s) {
        if (s == null || s.Px.Length == 0) return new double[] { 1.0, 0, 0 };
        var bins = new int[4096];
        long luma = 0; int n = s.W * s.H;
        for (int i = 0; i < s.Px.Length; i += 4) {
            int b = s.Px[i], g = s.Px[i + 1], r = s.Px[i + 2];
            bins[((r >> 4) << 8) | ((g >> 4) << 4) | (b >> 4)]++;
            luma += (299 * r + 587 * g + 114 * b) / 1000;
        }
        int max = 0, distinct = 0;
        foreach (var c in bins) { if (c > max) max = c; if (c > 0) distinct++; }
        return new double[] { (double)max / n, distinct, (double)luma / n };
    }

    // Share of pixels that differ (any channel by more than 24); 1.0 if sizes differ.
    public static double Diff(SvImage a, SvImage b) {
        if (a == null || b == null || a.W != b.W || a.H != b.H) return 1.0;
        int changed = 0, n = a.W * a.H;
        for (int i = 0; i < a.Px.Length; i += 4) {
            if (Math.Abs(a.Px[i] - b.Px[i]) > 24 || Math.Abs(a.Px[i + 1] - b.Px[i + 1]) > 24 || Math.Abs(a.Px[i + 2] - b.Px[i + 2]) > 24) changed++;
        }
        return (double)changed / n;
    }

    // ---- PNG (RGB, 8 bit, zlib via DeflateStream; no System.Drawing needed) ----
    static uint[] crcTable;
    static uint Crc(byte[] type, byte[] data) {
        if (crcTable == null) {
            crcTable = new uint[256];
            for (uint n = 0; n < 256; n++) { uint c = n; for (int k = 0; k < 8; k++) c = (c & 1) != 0 ? 0xEDB88320u ^ (c >> 1) : c >> 1; crcTable[n] = c; }
        }
        uint crc = 0xFFFFFFFFu;
        foreach (var b in type) crc = crcTable[(crc ^ b) & 0xFF] ^ (crc >> 8);
        foreach (var b in data) crc = crcTable[(crc ^ b) & 0xFF] ^ (crc >> 8);
        return crc ^ 0xFFFFFFFFu;
    }
    static void Be(Stream s, uint v) { s.WriteByte((byte)(v >> 24)); s.WriteByte((byte)(v >> 16)); s.WriteByte((byte)(v >> 8)); s.WriteByte((byte)v); }
    static void Chunk(Stream s, string type, byte[] data) {
        var t = Encoding.ASCII.GetBytes(type);
        Be(s, (uint)data.Length); s.Write(t, 0, 4); s.Write(data, 0, data.Length); Be(s, Crc(t, data));
    }
    public static void SavePng(SvImage img, string path) {
        int rowLen = img.W * 3 + 1;
        var raw = new byte[rowLen * img.H];
        int o = 0;
        for (int y = 0; y < img.H; y++) {
            raw[o++] = 0;
            int i = y * img.W * 4;
            for (int x = 0; x < img.W; x++, i += 4) { raw[o++] = img.Px[i + 2]; raw[o++] = img.Px[i + 1]; raw[o++] = img.Px[i]; }
        }
        byte[] deflated;
        using (var ms = new MemoryStream()) {
            using (var ds = new DeflateStream(ms, CompressionLevel.Optimal, true)) ds.Write(raw, 0, raw.Length);
            deflated = ms.ToArray();
        }
        uint a = 1, b = 0;
        foreach (var x in raw) { a = (a + x) % 65521; b = (b + a) % 65521; }
        uint adler = (b << 16) | a;
        var z = new byte[deflated.Length + 6];
        z[0] = 0x78; z[1] = 0x9C;
        Buffer.BlockCopy(deflated, 0, z, 2, deflated.Length);
        z[z.Length - 4] = (byte)(adler >> 24); z[z.Length - 3] = (byte)(adler >> 16); z[z.Length - 2] = (byte)(adler >> 8); z[z.Length - 1] = (byte)adler;
        var ihdr = new byte[13];
        ihdr[0] = (byte)(img.W >> 24); ihdr[1] = (byte)(img.W >> 16); ihdr[2] = (byte)(img.W >> 8); ihdr[3] = (byte)img.W;
        ihdr[4] = (byte)(img.H >> 24); ihdr[5] = (byte)(img.H >> 16); ihdr[6] = (byte)(img.H >> 8); ihdr[7] = (byte)img.H;
        ihdr[8] = 8; ihdr[9] = 2; // 8-bit RGB
        using (var fs = File.Create(path)) {
            fs.Write(new byte[] { 137, 80, 78, 71, 13, 10, 26, 10 }, 0, 8);
            Chunk(fs, "IHDR", ihdr);
            Chunk(fs, "IDAT", z);
            Chunk(fs, "IEND", new byte[0]);
        }
    }
}
'@

try {
    Add-Type -TypeDefinition $helper -Language CSharp
} catch {
    Fail "Add-Type of the Win32 helper failed: $($_.Exception.Message)"
    exit 1
}
Log ([SvShot]::DpiSetup())

# ------------------------------------------------------------------------------------
# Helpers
# ------------------------------------------------------------------------------------
$ExePath = (Resolve-Path -LiteralPath $Exe).Path
$ExeItem = Get-Item -LiteralPath $ExePath
Log "exe: $($ExeItem.Name) $($ExeItem.Length) bytes, sha256 $((Get-FileHash -LiteralPath $ExePath -Algorithm SHA256).Hash)"
if (Test-Path -LiteralPath (Join-Path $ExeItem.DirectoryName 'SefaVoice.portable')) {
    Warn "portable marker next to the exe: settings would be read from SefaVoice-data, not the throwaway APPDATA"
}
$WorkRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("sv-shots-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force -Path $WorkRoot | Out-Null

function ToScreen($geo, [double] $x, [double] $y) {
    return @([int][math]::Round($geo.ClientX + $x * $geo.Scale), [int][math]::Round($geo.ClientY + $y * $geo.Scale))
}

# Cursor to a place that cannot hover a widget: the title bar (non-client area).
function Park-Cursor($hwnd) {
    $g = [SvShot]::Geo($hwnd)
    $titleH = $g.ClientY - $g.FrameT
    if ($titleH -ge 10) {
        [SvShot]::Park([int](($g.FrameL + $g.FrameR) / 2), [int]($g.FrameT + $titleH / 2))
    } elseif ($g.FrameR + 40 -lt $g.ScreenW) {
        [SvShot]::Park($g.FrameR + 30, $g.FrameT + 30)
    } else {
        [SvShot]::Park($g.ScreenW - 2, $g.ScreenH - 2)
    }
}

# Best image of the window only: PrintWindow first, the screen rectangle if that is blank.
function Capture-Window($hwnd, [string] $label) {
    $g = [SvShot]::Geo($hwnd)
    $ok = $false
    $a = [SvShot]::PrintWindowFrame($hwnd, [ref] $ok)
    $sa = [SvShot]::Stats($a)
    $aDesc = if ($null -eq $a) { 'none' } else { "$($a.W)x$($a.H)" }
    Log ("  [{0}] PrintWindow ok={1} size={2} dominant={3:P1} colours={4} luma={5:0}" -f $label, $ok, $aDesc, $sa[0], $sa[1], $sa[2])
    if ($null -ne $a -and $sa[0] -le $Layout.BlankDominant) {
        return [pscustomobject]@{ Img = $a; Method = 'PrintWindow'; Stats = $sa }
    }
    [SvShot]::ForceForeground($hwnd) | Out-Null
    $ok2 = $false
    $b = [SvShot]::ScreenRect($g.FrameL, $g.FrameT, $g.FrameR - $g.FrameL, $g.FrameB - $g.FrameT, [ref] $ok2)
    $sb = [SvShot]::Stats($b)
    $bDesc = if ($null -eq $b) { 'none' } else { "$($b.W)x$($b.H)" }
    Log ("  [{0}] ScreenRect ok={1} size={2} dominant={3:P1} colours={4} luma={5:0}" -f $label, $ok2, $bDesc, $sb[0], $sb[1], $sb[2])
    if ($null -eq $b) { return [pscustomobject]@{ Img = $a; Method = 'PrintWindow'; Stats = $sa } }
    if ($null -eq $a -or $sb[1] -ge $sa[1]) { return [pscustomobject]@{ Img = $b; Method = 'ScreenRect'; Stats = $sb } }
    return [pscustomobject]@{ Img = $a; Method = 'PrintWindow'; Stats = $sa }
}

$script:Saved = New-Object System.Collections.Generic.List[string]
function Save-Capture($cap, [string] $name) {
    if ($null -eq $cap -or $null -eq $cap.Img) { Warn "$name : nothing to save"; return }
    $path = Join-Path $OutDir "$name.png"
    [SvShot]::SavePng($cap.Img, $path)
    $len = (Get-Item -LiteralPath $path).Length
    Log ("  saved {0}.png {1}x{2} via {3}, {4} bytes, dominant colour {5:P1}, {6} colours" -f $name, $cap.Img.W, $cap.Img.H, $cap.Method, $len, $cap.Stats[0], $cap.Stats[1])
    if ($cap.Stats[0] -gt $Layout.BlankDominant) { Warn "$name.png is mostly one colour ($('{0:P1}' -f $cap.Stats[0])): probably blank" }
    $script:Saved.Add("$name.png")
}

# Runs each attempt until the window image changes. An attempt is data:
#   @{ Kind = 'click'; X = <pt>; Y = <pt> }  or
#   @{ Kind = 'wheel'; X = <pt>; Y = <pt>; N = <notches, negative = up>; HoldMs = <ms> }
function Invoke-Attempt($hwnd, $a) {
    $g = [SvShot]::Geo($hwnd)
    $p = ToScreen $g $a.X $a.Y
    switch ($a.Kind) {
        'click' { return "click ($($a.X),$($a.Y)) -> screen $($p[0]),$($p[1]) " + [SvShot]::Click($p[0], $p[1]) }
        'wheel' {
            $r = [SvShot]::Wheel($p[0], $p[1], $a.N, $Layout.ScrollNotchMs)
            # Keep the pointer over the page while egui spreads the last notches over frames.
            Start-Sleep -Milliseconds $a.HoldMs
            $dir = if ($a.N -gt 0) { 'down' } else { 'up' }
            return "wheel $dir $([math]::Abs($a.N)) at ($($a.X),$($a.Y)) -> screen $($p[0]),$($p[1]) $r held $($a.HoldMs) ms"
        }
        default { throw "unknown attempt kind $($a.Kind)" }
    }
}

function Navigate($hwnd, $before, [object[]] $attempts, [string] $label, [bool] $warnIfNone = $true) {
    $i = 0
    foreach ($attempt in $attempts) {
        $i++
        if (-not [SvShot]::IsWindow($hwnd)) { Warn "$label : window is gone"; return $null }
        $fg = [SvShot]::ForceForeground($hwnd)
        $what = Invoke-Attempt $hwnd $attempt
        Log "  [$label] attempt $i/$($attempts.Count): $what foreground=$fg"
        Park-Cursor $hwnd
        Start-Sleep -Milliseconds $Layout.SettleMs
        $cap = Capture-Window $hwnd "$label#$i"
        $d = [SvShot]::Diff($before.Img, $cap.Img)
        Log ("  [{0}] changed pixels vs previous screen: {1:P2}" -f $label, $d)
        if ($d -gt $Layout.ChangedShare) { return $cap }
    }
    if ($warnIfNone) { Warn "$label : no attempt changed the window (screen not reached; adjust `$Layout)" }
    else { Log "  [$label] no attempt changed the window" }
    return $null
}

function Stop-OurApp([System.Diagnostics.Process] $proc) {
    if ($null -ne $proc) {
        try {
            if (-not $proc.HasExited) { $proc.Kill(); [void]$proc.WaitForExit(15000) }
            Log "  process $($proc.Id) stopped (exited=$($proc.HasExited) code=$(if ($proc.HasExited) { $proc.ExitCode } else { '?' }))"
        } catch { Warn "stopping process $($proc.Id) failed: $($_.Exception.Message)" }
    }
    # Any other instance started from the same exe (single instance: the next pass must start
    # a new primary process).
    Get-Process -Name $ExeItem.BaseName -ErrorAction SilentlyContinue | ForEach-Object {
        $p = $_
        $path = $null
        try { $path = $p.Path } catch { $path = $null }
        if ($path -and ((Resolve-Path -LiteralPath $path).Path -eq $ExePath)) {
            Log "  leftover instance $($p.Id) of the same exe: stopping"
            try { $p.Kill(); [void]$p.WaitForExit(15000) } catch { Warn "leftover $($p.Id): $($_.Exception.Message)" }
        }
    }
}

function Copy-AppLog([string] $dataDir, [string] $lang, [bool] $windowSeen = $true) {
    $logs = Join-Path $dataDir 'logs'
    if (-not (Test-Path -LiteralPath $logs)) { Log "  no app log folder in the throwaway profile"; return }
    $dest = Join-Path $OutDir "applog-$lang"
    New-Item -ItemType Directory -Force -Path $dest | Out-Null
    Get-ChildItem -LiteralPath $logs -File | ForEach-Object {
        $file = $_
        Copy-Item -LiteralPath $_.FullName -Destination $dest
        Log "  app log copied: applog-$lang/$($_.Name) ($($_.Length) bytes)"
        Get-Content -LiteralPath $_.FullName -ErrorAction SilentlyContinue |
            Where-Object { $_ -match '(?i)ui failed|opengl|renderer|already running|single instance|panic|error' } |
            Select-Object -First 20 | ForEach-Object {
                Log "  app log: $_"
                if ($_ -match '(?i)ui failed|opengl') { Write-Host "::error title=app window::$_" }
            }
        # The integrator can read job logs but not artifacts: when the window never appeared,
        # echo a short app log whole (the app's own logs redact secrets and addresses).
        if (-not $windowSeen) {
            $f = $file
            $lines = @(Get-Content -LiteralPath $f.FullName -ErrorAction SilentlyContinue)
            if ($lines.Count -lt 200) {
                Write-Host "=====BEGIN-APPLOG applog-$lang/$($f.Name) $($lines.Count) lines====="
                $lines | ForEach-Object { Write-Host $_ }
                Write-Host "=====END-APPLOG applog-$lang/$($f.Name)====="
            } else {
                Log "  app log applog-$lang/$($f.Name) has $($lines.Count) lines (>= 200): not echoed"
            }
        }
    }
}

# ------------------------------------------------------------------------------------
# One pass: a throwaway profile in `$lang`; pictures named "$tag-NN-...". At most
# `$maxScroll` scrolled Settings pictures.
# ------------------------------------------------------------------------------------
$script:windowMissing = 0
$script:passCount = 0
$script:prevPid = 0
$script:callShots = @{}

Stop-OurApp $null

function Invoke-Pass([string] $lang, [string] $tag, [int] $maxScroll) {
    $script:passCount++
    Log "===== pass $tag (language $lang) ====="
    if ([SvShot]::GetForegroundWindow() -eq [IntPtr]::Zero) { Log "  no foreground window before start" }

    # Throwaway profile with the language preset.
    $profileRoot = Join-Path $WorkRoot "profile-$tag"
    $roaming = Join-Path $profileRoot 'Roaming'
    $dataDir = Join-Path $roaming 'SefaVoice'
    New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
    $settingsText = "version = 1`n`n[ui]`nlanguage = `"$lang`"`n"
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.toml'), $settingsText, (New-Object System.Text.UTF8Encoding($false)))
    Log "  settings.toml written (version = 1, [ui] language = `"$lang`"); no firewall-note marker (=> not paired)"

    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $ExePath
    $psi.WorkingDirectory = $profileRoot
    $psi.UseShellExecute = $false
    $psi.Environment['APPDATA'] = $roaming
    if ($RendererEnv) { $psi.Environment['SEFAVOICE_RENDERER'] = $RendererEnv; Log "  SEFAVOICE_RENDERER=$RendererEnv (Windows: wgpu only for 'wgpu', else glow)" }
    $proc = $null
    $hwnd = [IntPtr]::Zero
    try {
        $proc = [System.Diagnostics.Process]::Start($psi)
        Log "  started pid $($proc.Id) (previous pass pid $script:prevPid)"
        if ($proc.Id -eq $script:prevPid) { Warn "same pid as the previous pass" }
        $script:prevPid = $proc.Id

        $deadline = (Get-Date).AddSeconds($WindowTimeoutSec)
        $lastSeen = ''
        while ((Get-Date) -lt $deadline) {
            if ($proc.HasExited) { Fail "pass $lang : the app exited before a window appeared (exit code $($proc.ExitCode))"; break }
            $hwnd = [SvShot]::FindAppWindow([uint32]$proc.Id, 'SefaVoice')
            if ($hwnd -ne [IntPtr]::Zero) { break }
            $seen = ([SvShot]::TopWindowsOf([uint32]$proc.Id) | ForEach-Object { [SvShot]::Describe($_) }) -join ' | '
            if ($seen -ne $lastSeen) { Log "  windows of pid so far: $(if ($seen) { $seen } else { '(none)' })"; $lastSeen = $seen }
            Start-Sleep -Milliseconds 500
        }

        if ($hwnd -eq [IntPtr]::Zero) {
            $script:windowMissing++
            if (-not $proc.HasExited) { Fail "pass $lang : no window within $WindowTimeoutSec s" }
            $ok = $false
            $full = [SvShot]::FullScreen([ref] $ok)
            if ($null -ne $full) {
                $st = [SvShot]::Stats($full)
                Save-Capture ([pscustomobject]@{ Img = $full; Method = 'FullScreen(diagnostic)'; Stats = $st }) "diag-fullscreen-$tag"
            }
            return
        }

        Log "  window: $([SvShot]::Describe($hwnd))"
        Log "  geometry before move: $([SvShot]::Geo($hwnd))"
        [SvShot]::PlaceTopLeft($hwnd)
        $fg = [SvShot]::ForceForeground($hwnd)
        $g = [SvShot]::Geo($hwnd)
        Log "  geometry after move: $g foreground=$fg"
        $expW = [math]::Round(600 * $g.Scale); $expH = [math]::Round(680 * $g.Scale)
        if ([math]::Abs($g.ClientW - $expW) -gt 2 -or [math]::Abs($g.ClientH - $expH) -gt 2) {
            Warn "client area $($g.ClientW)x$($g.ClientH) differs from the expected ${expW}x${expH} (600x680 at scale $($g.Scale)); coordinates may be off"
        }
        if ($g.FrameB -gt $g.ScreenH) { Warn "window bottom $($g.FrameB) is below the screen height $($g.ScreenH): ScreenRect fallback would be cut" }
        Park-Cursor $hwnd

        # Wait for the first real paint.
        $paintDeadline = (Get-Date).AddSeconds($Layout.FirstPaintWaitSec)
        Start-Sleep -Milliseconds 1500
        $cap = Capture-Window $hwnd 'first-paint'
        while ($cap.Stats[0] -gt $Layout.BlankDominant -and (Get-Date) -lt $paintDeadline) {
            Start-Sleep -Milliseconds 1000
            $cap = Capture-Window $hwnd 'first-paint'
        }
        Start-Sleep -Milliseconds $Layout.SettleMs
        $cap = Capture-Window $hwnd '01-call'

        # 01: Call tab as first opened.
        Save-Capture $cap "$tag-01-call"
        $script:callShots[$tag] = $cap

        # 02: one of the two big buttons -> "same home or apart?".
        $attempts = @()
        for ($y = $Layout.ChooseYFrom; $y -le $Layout.ChooseYTo; $y += $Layout.ChooseYStep) {
            $attempts += @{ Kind = 'click'; X = $Layout.ChooseX; Y = $y }
        }
        $next = Navigate $hwnd $cap $attempts "$tag-02"
        if ($null -ne $next) { Save-Capture $next "$tag-02-wizard-place"; $cap = $next }

        # 03: Settings tab.
        $attempts = @()
        for ($x = $Layout.TabXFrom; $x -le $Layout.TabXTo; $x += $Layout.TabXStep) {
            $attempts += @{ Kind = 'click'; X = $x; Y = $Layout.TabY }
        }
        $next = Navigate $hwnd $cap $attempts "$tag-03"
        if ($null -ne $next) {
            Save-Capture $next "$tag-03-settings"
            $cap = $next
            # 04, 05, ...: scroll down the Settings page one page-sized step at a time until
            # it stops changing. Each picture is compared with the previous one.
            $n = 4
            $shots = 0
            while ($shots -lt $maxScroll) {
                $label = "{0}-{1:00}" -f $tag, $n
                $steps = @(
                    @{ Kind = 'wheel'; X = $Layout.ScrollX; Y = $Layout.ScrollY; N = $Layout.ScrollPageNotches; HoldMs = $Layout.ScrollHoldMs },
                    @{ Kind = 'wheel'; X = $Layout.ScrollAltX; Y = $Layout.ScrollAltY; N = $Layout.ScrollPageNotches; HoldMs = 2 * $Layout.ScrollHoldMs }
                )
                $next = Navigate $hwnd $cap $steps $label $false
                if ($null -eq $next) {
                    # End of the page, or the wheel is not reaching the page? One notch UP
                    # tells them apart: if that changes the picture, scrolling works and the
                    # bottom was reached.
                    $up = @{ Kind = 'wheel'; X = $Layout.ScrollX; Y = $Layout.ScrollY; N = -1; HoldMs = $Layout.ScrollHoldMs }
                    $probe = Navigate $hwnd $cap @($up) "$label-probe-up" $false
                    if ($null -ne $probe) {
                        Log "  [$label] bottom of the Settings page reached after $shots scrolled picture(s) (one notch up does scroll)"
                    } else {
                        Warn "$label : the Settings page did not scroll (neither down nor one notch up); $shots scrolled picture(s)"
                    }
                    break
                }
                Save-Capture $next ("{0}-{1:00}-settings-scrolled" -f $tag, $n)
                $cap = $next
                $n++
                $shots++
            }
            if ($shots -ge $maxScroll) { Log "  [$tag] scroll limit ($maxScroll) reached; the page may continue below" }
        } else {
            Warn "pass $lang : Settings tab not reached; scrolled Settings screens skipped"
        }
    } catch {
        Fail "pass $lang : $($_.Exception.Message) at line $($_.InvocationInfo.ScriptLineNumber)"
    } finally {
        Stop-OurApp $proc
        Start-Sleep -Milliseconds 1500
        Copy-AppLog $dataDir $tag ($hwnd -ne [IntPtr]::Zero)
    }
}

foreach ($lang in $Languages) {
    Invoke-Pass $lang $lang.ToLowerInvariant() $Layout.ScrollMaxShots
}

# ------------------------------------------------------------------------------------
# Dark pass (CI runner only; see the header). Turkish, four pictures.
# ------------------------------------------------------------------------------------
if ($env:GITHUB_ACTIONS -eq 'true') {
    $themeKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize'
    $themeName = 'AppsUseLightTheme'
    $keyExisted = Test-Path -LiteralPath $themeKey
    $hadValue = $false
    $oldValue = $null
    try {
        if (-not $keyExisted) { New-Item -Path $themeKey -Force | Out-Null }
        $item = Get-ItemProperty -LiteralPath $themeKey -Name $themeName -ErrorAction SilentlyContinue
        if ($null -ne $item) { $hadValue = $true; $oldValue = $item.$themeName }
        Log "dark pass: $themeName was $(if ($hadValue) { $oldValue } else { 'not set' }) (key existed: $keyExisted); setting 0 (dark) for this pass"
        New-ItemProperty -LiteralPath $themeKey -Name $themeName -PropertyType DWord -Value 0 -Force | Out-Null
        Start-Sleep -Milliseconds 1500
        Invoke-Pass 'Tr' 'dark' 1
    } catch {
        Fail "dark pass: $($_.Exception.Message) at line $($_.InvocationInfo.ScriptLineNumber)"
    } finally {
        try {
            if ($hadValue) {
                New-ItemProperty -LiteralPath $themeKey -Name $themeName -PropertyType DWord -Value $oldValue -Force | Out-Null
                Log "dark pass: $themeName restored to $oldValue"
            } elseif (Test-Path -LiteralPath $themeKey) {
                Remove-ItemProperty -LiteralPath $themeKey -Name $themeName -ErrorAction SilentlyContinue
                if (-not $keyExisted) { Remove-Item -LiteralPath $themeKey -ErrorAction SilentlyContinue }
                Log "dark pass: $themeName removed again (it did not exist before)"
            }
        } catch { Warn "dark pass: restoring $themeName failed: $($_.Exception.Message)" }
    }
    if ($script:callShots.ContainsKey('tr') -and $script:callShots.ContainsKey('dark')) {
        $d = [SvShot]::Diff($script:callShots['tr'].Img, $script:callShots['dark'].Img)
        Log ("tr vs dark Call screen: {0:P2} of pixels differ (about 0 % would mean the app stayed light)" -f $d)
        if ($d -le 0.05) { Warn "the dark pass looks like the light one: the app may not have picked up the dark app theme" }
    }
} else {
    Log "dark pass skipped: not running on CI (GITHUB_ACTIONS is not 'true'); the registry is not touched"
}

# Evidence that the language preset took effect: the two Call screens must differ.
if ($script:callShots.ContainsKey('tr') -and $script:callShots.ContainsKey('en')) {
    $d = [SvShot]::Diff($script:callShots['tr'].Img, $script:callShots['en'].Img)
    Log ("tr vs en Call screen: {0:P2} of pixels differ (0 % would mean the language preset did not apply)" -f $d)
    if ($d -le 0.001) { Warn "Turkish and English Call screens are identical" }
}

try { Remove-Item -Recurse -Force -LiteralPath $WorkRoot -ErrorAction Stop } catch { Log "  temp profile not removed: $($_.Exception.Message)" }

Log "saved: $($script:Saved.Count) file(s): $($script:Saved -join ', ')"
if ($env:GITHUB_STEP_SUMMARY) {
    $summary = @('## SefaVoice screenshots', '', ('Artifact sefavoice-screenshots: {0} PNG file(s).' -f $script:Saved.Count), '')
    $summary += $script:Saved | ForEach-Object { "- $_" }
    if ($script:windowMissing -gt 0) { $summary += '', "**The window did not appear in $script:windowMissing pass(es)**; see capture-log.txt and applog-*/." }
    Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Value ($summary -join "`n") -Encoding utf8
}

# The integrator can read job logs but not artifacts: print the window PNGs into the log as
# base64 (the diagnostic full-screen ones only when no window PNG exists). capture-log.txt is
# already in the job log line by line (Log writes every line with Write-Host).
$dump = @($script:Saved | Where-Object { $_ -notlike 'diag-*' })
if ($dump.Count -eq 0) { $dump = @($script:Saved) }
# Size of the dump up front (up to 2 x 11 + 4 dark window PNGs; base64 in 4000-char lines).
$dumpBytes = 0
foreach ($name in $dump) { $f = Join-Path $OutDir $name; if (Test-Path -LiteralPath $f) { $dumpBytes += (Get-Item -LiteralPath $f).Length } }
Log ("log dump: {0} PNG file(s), {1:N0} bytes before base64 (~{2:N0} KB in the log)" -f $dump.Count, $dumpBytes, ($dumpBytes * 4 / 3 / 1024))
foreach ($name in $dump) {
    $path = Join-Path $OutDir $name
    if (-not (Test-Path -LiteralPath $path)) { Warn "$name : not found for the log dump"; continue }
    $bytes = [System.IO.File]::ReadAllBytes($path)
    $sha = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
    $b64 = [Convert]::ToBase64String($bytes)
    Write-Host "=====BEGIN-PNG $name $($bytes.Length) $sha====="
    for ($i = 0; $i -lt $b64.Length; $i += 4000) {
        Write-Host $b64.Substring($i, [math]::Min(4000, $b64.Length - $i))
    }
    Write-Host "=====END-PNG $name====="
}

if ($script:windowMissing -gt 0) { Fail "window never appeared in $script:windowMissing of $script:passCount pass(es)"; exit 1 }
if (@($script:Saved | Where-Object { $_ -notlike 'diag-*' }).Count -eq 0) { Fail "no window screenshot was saved"; exit 1 }
exit 0
