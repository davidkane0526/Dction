// 临时诊断：启动 dction.exe，记录主窗口、玻璃窗口的状态和屏幕上真实看到的颜色。
using System; using System.Collections.Generic; using System.Diagnostics; using System.Drawing;
using System.Drawing.Imaging; using System.IO; using System.Runtime.InteropServices; using System.Text;
using System.Threading; using System.Windows.Forms;
static class P {
  delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32")] static extern bool EnumWindows(EnumProc f, IntPtr l);
  [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32")] static extern IntPtr GetWindow(IntPtr h, uint c);
  [DllImport("user32")] static extern IntPtr GetForegroundWindow();
  [DllImport("user32")] static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32")] static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32")] static extern bool SetProcessDPIAware();
  [DllImport("user32")] static extern bool SetCursorPos(int x, int y);
  [DllImport("user32")] static extern void mouse_event(uint f, int x, int y, uint d, IntPtr e);
  [DllImport("dwmapi")] static extern int DwmGetWindowAttribute(IntPtr h, int a, out int v, int n);
  [DllImport("kernel32")] static extern void GetSystemTimePreciseAsFileTime(out long t);
  [DllImport("winmm")] static extern uint timeBeginPeriod(uint p);
  static long Now() { long t; GetSystemTimePreciseAsFileTime(out t); return t; }
  static string Class(IntPtr h) { var s = new StringBuilder(128); GetClassName(h, s, 128); return s.ToString(); }
  static int Cloak(IntPtr h) { int v; return DwmGetWindowAttribute(h, 14, out v, 4) == 0 ? v : -1; }
  static IntPtr main, glass, bgHwnd;
  static void Find(uint pid) {
    IntPtr m = IntPtr.Zero, g = IntPtr.Zero;
    EnumWindows(delegate(IntPtr h, IntPtr l) {
      uint p; GetWindowThreadProcessId(h, out p); if (p != pid) return true;
      string c = Class(h);
      if (c == "DKMaterial.BackdropHost" && g == IntPtr.Zero) g = h;
      else if (c.StartsWith("Dction") && GetWindow(h, 3) != IntPtr.Zero | true && Title(h) == "Dction") m = h;
      return true; }, IntPtr.Zero);
    main = m; glass = g;
  }
  [DllImport("user32", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  static string Title(IntPtr h) { var s = new StringBuilder(64); GetWindowText(h, s, 64); return s.ToString(); }
  static string State() {
    if (main == IntPtr.Zero) return "none";
    bool mv = IsWindowVisible(main);
    string g = "-";
    if (glass != IntPtr.Zero) {
      IntPtr o = GetWindow(glass, 4);
      g = "v" + (IsWindowVisible(glass) ? 1 : 0) + "c" + Cloak(glass) + (o == main ? "owned" : "") +
          (GetWindow(main, 2) == glass ? "behind" : GetWindow(glass, 2) == main ? "ABOVE" : "AWAY");
    }
    return "main v" + (mv ? 1 : 0) + "c" + Cloak(main) + (GetForegroundWindow() == main ? "fg" : "") + " glass " + g;
  }
  static readonly Rectangle R = new Rectangle(500, 72, 128, 1);
  static Bitmap bmp = new Bitmap(128, 1, PixelFormat.Format32bppRgb);
  // 条纹的明暗差：没有玻璃又透明时很大；有玻璃时很小；看平均色分辨玻璃和实色
  static void Sample(out int amp, out int r, out int g, out int b) {
    using (var gr = Graphics.FromImage(bmp)) gr.CopyFromScreen(R.Location, Point.Empty, R.Size, CopyPixelOperation.SourceCopy);
    var d = bmp.LockBits(new Rectangle(0,0,128,1), ImageLockMode.ReadOnly, PixelFormat.Format32bppRgb);
    var px = new byte[512]; Marshal.Copy(d.Scan0, px, 0, 512); bmp.UnlockBits(d);
    int lo = 255, hi = 0; r = g = b = 0;
    for (int i = 0; i < 128; i++) { int v = px[i*4+2]; lo = Math.Min(lo, v); hi = Math.Max(hi, v); b += px[i*4]; g += px[i*4+1]; r += v; }
    amp = hi - lo; r /= 128; g /= 128; b /= 128;
  }
  static void Watch(uint pid, int ms, string log, long t0, string stage) {
    var end = Now() + ms * 10000L; string last = null; int la = -99, lr = -99, lg = -99, lb = -99; long nextShot = 0;
    var sb = new StringBuilder();
    while (Now() < end) {
      if (main == IntPtr.Zero || glass == IntPtr.Zero || !IsWindowVisible(main) || GetClass(glass)) Find(pid);
      string s = State();
      if (s != last) { last = s; sb.AppendLine(Now() + " W " + s); }
      if (Now() >= nextShot) {
        nextShot = Now() + 80000; int a, r, g, b; Sample(out a, out r, out g, out b);
        if (Math.Abs(a-la) > 4 || Math.Abs(r-lr) + Math.Abs(g-lg) + Math.Abs(b-lb) > 5) { la=a; lr=r; lg=g; lb=b; sb.AppendLine(Now() + " P amp=" + a + " rgb=" + r + "," + g + "," + b); }
      }
      Thread.Sleep(1);
    }
    sb.AppendLine(Now() + " E " + stage + " " + State() + " amp=" + la + " rgb=" + lr + "," + lg + "," + lb);
    File.AppendAllText(log, sb.ToString());
  }
  static bool GetClass(IntPtr h) { return Class(h) != "DKMaterial.BackdropHost"; }
  static void Shot(string path) {
    var b = Screen.PrimaryScreen.Bounds;
    using (var m = new Bitmap(b.Width, b.Height)) { using (var g = Graphics.FromImage(m)) g.CopyFromScreen(0,0,0,0,b.Size); m.Save(path, ImageFormat.Png); }
  }
  class Stripes : Form {
    protected override bool ShowWithoutActivation { get { return false; } }
    protected override void OnPaintBackground(PaintEventArgs e) {
      for (int x = 0; x < Width; x += 16) { e.Graphics.FillRectangle(Brushes.Red, x, 0, 8, Height); e.Graphics.FillRectangle(Brushes.Cyan, x+8, 0, 8, Height); }
    }
  }
  [STAThread] static int Main(string[] a) {
    // exe 输出目录 标签 次数 模式(plain,stress,back) 模拟编译毫秒
    SetProcessDPIAware(); timeBeginPeriod(1);
    string exe = a[0], dir = a[1], tag = a[2]; int runs = int.Parse(a[3]); string mode = a[4]; string fake = a.Length > 5 ? a[5] : "";
    string kind = a.Length > 6 ? a[6] : "desktop_acrylic";
    Directory.CreateDirectory(dir);
    var ready = new ManualResetEvent(false);
    var ui = new Thread(delegate() {
      var f = new Stripes { FormBorderStyle = FormBorderStyle.None, StartPosition = FormStartPosition.Manual, Bounds = Screen.PrimaryScreen.Bounds, Text = "stripes", ShowInTaskbar = false };
      f.Shown += delegate { bgHwnd = f.Handle; ready.Set(); }; Application.Run(f); });
    ui.SetApartmentState(ApartmentState.STA); ui.IsBackground = true; ui.Start(); ready.WaitOne(); Thread.Sleep(300);
    var stop = false; var load = new List<Thread>(); IntPtr oldAff = IntPtr.Zero; Process dwm = null;
    if (mode.Contains("stress")) {
      dwm = Process.GetProcessesByName("dwm")[0];
      try { foreach (var d in Process.GetProcessesByName("dwm")) if (d.SessionId == Process.GetCurrentProcess().SessionId) dwm = d; oldAff = dwm.ProcessorAffinity; } catch (Exception e) { Console.WriteLine("dwm: " + e.Message); }
      for (int i = 0; i < Environment.ProcessorCount * 3; i++) { var t = new Thread(delegate() { double x = 1; while (!stop) x = Math.Sqrt(x + 1); }); t.IsBackground = true; t.Priority = ThreadPriority.AboveNormal; t.Start(); load.Add(t); }
    }
    for (int i = 0; i < runs; i++) {
      string app = Path.Combine(Path.GetTempPath(), "dc-" + tag + "-" + i); Directory.CreateDirectory(Path.Combine(app, "Dction"));
      File.WriteAllText(Path.Combine(app, "Dction", "ui_state.json"), "{\"theme_mode\":\"dark\",\"material_kind\":\"" + kind + "\",\"auto_check_updates\":false,\"window_pos\":[20.0,60.0],\"window_size\":[980.0,600.0],\"page\":\"actions\"}");
      string log = Path.GetFullPath(Path.Combine(dir, tag + "-" + i + ".txt")); if (File.Exists(log)) File.Delete(log);
      SetForegroundWindow(bgHwnd); Thread.Sleep(120);
      var si = new ProcessStartInfo(exe) { UseShellExecute = false }; si.EnvironmentVariables["APPDATA"] = app;
      si.EnvironmentVariables["DCTION_TRACE"] = log + ".app";
      if (fake != "" && fake != "0") si.EnvironmentVariables["DCTION_TEST_COMPILE"] = fake;
      main = glass = IntPtr.Zero; long t0 = Now(); File.AppendAllText(log, t0 + " W start\r\n");
      var p = Process.Start(si); uint pid = (uint)p.Id;
      if (mode.Contains("steal")) { new Thread(delegate() { for (int k = 0; k < 60; k++) { SetForegroundWindow(bgHwnd); Thread.Sleep(25); } }) { IsBackground = true }.Start(); }
      Watch(pid, 2600, log, t0, "opened");
      if (i == 0) Shot(Path.Combine(dir, tag + "-opened.png"));
      if (mode.Contains("back")) {
        File.AppendAllText(log, Now() + " W close\r\n"); PostMessage(main, 0x10, IntPtr.Zero, IntPtr.Zero); Thread.Sleep(700);
        SetForegroundWindow(bgHwnd); Thread.Sleep(100); glass = IntPtr.Zero;
        File.AppendAllText(log, Now() + " W reopen\r\n"); Process.Start(si); Watch(pid, 1800, log, t0, "reopened");
      }
      // 点一下别的地方（右下角露出的条纹窗口）
      SetCursorPos(Screen.PrimaryScreen.Bounds.Width - 6, 300); mouse_event(2,0,0,0,IntPtr.Zero); mouse_event(4,0,0,0,IntPtr.Zero);
      File.AppendAllText(log, Now() + " W click\r\n"); 
      Watch(pid, 700, log, t0, "clicked");
      if (i == 0) Shot(Path.Combine(dir, tag + "-clicked.png"));
      try { p.Kill(); p.WaitForExit(3000); } catch {}
      Thread.Sleep(150);
      string tr = log + ".app"; if (File.Exists(tr)) { File.AppendAllText(log, File.ReadAllText(tr)); File.Delete(tr); }
      var lines = new List<string>(File.ReadAllLines(log)); lines.Sort(StringComparer.Ordinal);
      for (int k = 0; k < lines.Count; k++) { int sp = lines[k].IndexOf(' '); if (sp > 0) { long t; if (long.TryParse(lines[k].Substring(0, sp), out t)) lines[k] = ((t - t0) / 10000.0).ToString("0.0", System.Globalization.CultureInfo.InvariantCulture).PadLeft(8) + lines[k].Substring(sp); } }
      File.WriteAllLines(log, lines.ToArray());
      try { Directory.Delete(app, true); } catch {}
    }
    stop = true; return 0;
  }
}
