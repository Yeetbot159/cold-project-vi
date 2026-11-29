// AMD Fluid Motion Frames (AFMF, the driver's frame generation on Radeon RX 6000 and newer) read and switched
// through AMD's ADLX (amdadlx64.dll, which the driver installs), as AMD Software's Gaming > Graphics page does.
// It is one setting for every game: ADLX has no per-game switch for it. Asked by players (Savio, 29/11/2026).
//
// The calls follow ADLX's C interface (github.com/GPUOpen-LibrariesAndSDKs/ADLX, SDK/Include, 2.0):
//   ADLXQueryFullVersion(&version); ADLXInitialize(version, &system)
//   IADLXSystem vtable 7: Get3DSettingsServices(&services)
//   services->QueryInterface(L"IADLX3DSettingsServices1") vtable 2, then vtable 17: GetAMDFluidMotionFrames(&afmf)
//   IADLX3DAMDFluidMotionFrames vtable 3 IsSupported, 4 IsEnabled, 5 SetEnabled (adlx_bool: one byte)
//   every interface: vtable 1 Release; ADLXTerminate() at the end.
// Not tried on a Radeon by us (the author's PC is NVIDIA): so the launcher runs it in a child process of its own
// ("--afmf status|on|off"), and a wrong guess ends that process, not the launcher.
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;

namespace VIctoryLauncher
{
    static class AmdFluidMotion
    {
        [DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)] static extern IntPtr LoadLibrary(string name);
        [DllImport("kernel32", CharSet = CharSet.Ansi)] static extern IntPtr GetProcAddress(IntPtr module, string name);

        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] delegate int QueryFullVersionFn(out ulong version);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] delegate int InitializeFn(ulong version, out IntPtr system);
        [UnmanagedFunctionPointer(CallingConvention.Cdecl)] delegate int TerminateFn();
        [UnmanagedFunctionPointer(CallingConvention.StdCall)] delegate int GetOut(IntPtr self, out IntPtr result);
        [UnmanagedFunctionPointer(CallingConvention.StdCall, CharSet = CharSet.Unicode)] delegate int QueryInterfaceFn(IntPtr self, string id, out IntPtr result);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)] delegate int GetBool(IntPtr self, out byte value);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)] delegate int SetBool(IntPtr self, byte value);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)] delegate int ReleaseFn(IntPtr self);

        const int Ok = 0, AlreadyEnabled = 1;

        static T Slot<T>(IntPtr self, int index) where T : class
        {
            var table = Marshal.ReadIntPtr(self);
            return Marshal.GetDelegateForFunctionPointer(Marshal.ReadIntPtr(table, index * IntPtr.Size), typeof(T)) as T;
        }

        static void Release(IntPtr p) { if (p != IntPtr.Zero) Slot<ReleaseFn>(p, 1)(p); }

        // In this process: "on", "off", "unsupported", or what went wrong. `set`: null only reads.
        internal static string Run(bool? set)
        {
            var dll = LoadLibrary("amdadlx64.dll");
            if (dll == IntPtr.Zero) return "no AMD driver with ADLX (amdadlx64.dll)";
            var query = GetProcAddress(dll, "ADLXQueryFullVersion");
            var init = GetProcAddress(dll, "ADLXInitialize");
            var term = GetProcAddress(dll, "ADLXTerminate");
            if (query == IntPtr.Zero || init == IntPtr.Zero || term == IntPtr.Zero) return "ADLX without its entry points";
            ulong version;
            int r = ((QueryFullVersionFn)Marshal.GetDelegateForFunctionPointer(query, typeof(QueryFullVersionFn)))(out version);
            if (r != Ok) return "ADLX version: " + r;
            IntPtr system;
            r = ((InitializeFn)Marshal.GetDelegateForFunctionPointer(init, typeof(InitializeFn)))(version, out system);
            if (r != Ok && r != 2 || system == IntPtr.Zero) return "ADLX did not start: " + r;
            IntPtr services = IntPtr.Zero, services1 = IntPtr.Zero, afmf = IntPtr.Zero;
            try
            {
                r = Slot<GetOut>(system, 7)(system, out services);
                if (r != Ok || services == IntPtr.Zero) return "no 3D settings services: " + r;
                r = Slot<QueryInterfaceFn>(services, 2)(services, "IADLX3DSettingsServices1", out services1);
                if (r != Ok || services1 == IntPtr.Zero) return "unsupported";
                r = Slot<GetOut>(services1, 17)(services1, out afmf);
                if (r != Ok || afmf == IntPtr.Zero) return "unsupported";
                byte supported;
                r = Slot<GetBool>(afmf, 3)(afmf, out supported);
                if (r != Ok || supported == 0) return "unsupported";
                if (set.HasValue)
                {
                    r = Slot<SetBool>(afmf, 5)(afmf, (byte)(set.Value ? 1 : 0));
                    if (r != Ok && r != AlreadyEnabled) return "could not switch it: " + r;
                }
                byte enabled;
                r = Slot<GetBool>(afmf, 4)(afmf, out enabled);
                if (r != Ok) return "could not read it: " + r;
                return enabled != 0 ? "on" : "off";
            }
            finally
            {
                Release(afmf); Release(services1); Release(services);
                ((TerminateFn)Marshal.GetDelegateForFunctionPointer(term, typeof(TerminateFn)))();
            }
        }

        // "--afmf status|on|off" in a child launcher: 0 off, 1 on, 2 not on this card or driver, 3 anything else
        // (written to stdout).
        internal static int Child(string[] args)
        {
            int adlx = Array.IndexOf(args, "--adlx");
            if (adlx >= 0)
            {
                var mode = adlx + 1 < args.Length ? args[adlx + 1] : "report";
                string view;
                try { view = Dump(mode == "quiet"); } catch (Exception e) { view = "adlx=" + e.Message; }
                Console.WriteLine(view);
                return view.StartsWith("adlx=none") || view.Contains("3d-settings=absent") ? 2 : 0;
            }
            int at = Array.IndexOf(args, "--afmf");
            var what = at >= 0 && at + 1 < args.Length ? args[at + 1] : "status";
            string s;
            try { s = Run(what == "on" ? true : what == "off" ? false : (bool?)null); }
            catch (Exception e) { s = e.Message; }
            Console.WriteLine(s);
            return s == "off" ? 0 : s == "on" ? 1 : s == "unsupported" || s.StartsWith("no AMD") ? 2 : 3;
        }

        // From the launcher: the child's answer, "on", "off", "unsupported", or what went wrong.
        internal static string Ask(string what)
        {
            try
            {
                var psi = new ProcessStartInfo(Process.GetCurrentProcess().MainModule.FileName, "--afmf " + what)
                    { UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true };
                using (var p = Process.Start(psi))
                {
                    var text = p.StandardOutput.ReadToEnd().Trim();
                    if (!p.WaitForExit(15000)) { try { p.Kill(); } catch (Exception) { } return "ADLX did not answer"; }
                    if (p.ExitCode == 0) return "off";
                    if (p.ExitCode == 1) return "on";
                    if (p.ExitCode == 2) return "unsupported";
                    return text.Length > 0 && p.ExitCode == 3 ? text : "ADLX stopped (code 0x" + p.ExitCode.ToString("X") + ")";
                }
            }
            catch (Exception e) { return e.Message; }
        }

        [UnmanagedFunctionPointer(CallingConvention.StdCall)] delegate int GetUInt(IntPtr self, out uint value);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)] delegate int AtFn(IntPtr self, uint location, out IntPtr item);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)] delegate int GetGpuOut(IntPtr self, IntPtr gpu, out IntPtr result);
        [UnmanagedFunctionPointer(CallingConvention.StdCall, CharSet = CharSet.Ansi)] delegate int GetNameFn(IntPtr self, out IntPtr name);

        /// The card ADLX knows (the first of its GPU list) and its name, or nothing: the list's Size
        /// answered 1 on the RX 9070 XT (2026-11-29) but its At answered INVALID_ARGS for every slot
        /// tried, so a card is used where one comes back and nothing is guessed where one does not.
        static IntPtr Gpu(IntPtr system, out IntPtr list, out string name)
        {
            list = IntPtr.Zero; name = null;
            if (Slot<GetOut>(system, 3)(system, out list) != Ok || list == IntPtr.Zero) return IntPtr.Zero;
            uint n;
            if (Slot<GetUInt>(list, 3)(list, out n) != Ok || n == 0) { Release(list); list = IntPtr.Zero; return IntPtr.Zero; }
            IntPtr gpu = IntPtr.Zero;
            if (Slot<AtFn>(list, 7)(list, 0, out gpu) != Ok || gpu == IntPtr.Zero)
            {
                Release(list); list = IntPtr.Zero; return IntPtr.Zero;
            }
            IntPtr text;
            if (Slot<GetNameFn>(gpu, 7)(gpu, out text) == Ok && text != IntPtr.Zero) name = Marshal.PtrToStringAnsi(text);
            return gpu;
        }

        /// One of the driver's FSR switches: "supported|enabled" or why it is not there.
        static string Switch(IntPtr iface)
        {
            if (iface == IntPtr.Zero) return "not in this driver";
            byte supported = 0, enabled = 0;
            if (Slot<GetBool>(iface, 3)(iface, out supported) != Ok) return "unreadable";
            if (supported == 0) return "unsupported";
            if (Slot<GetBool>(iface, 4)(iface, out enabled) != Ok) return "unreadable";
            return enabled != 0 ? "on" : "off";
        }

        // ---------------------------------------------------------------- the driver's own view
        // What AMD Software itself would show, read through ADLX: AMD Fluid Motion Frames, and the
        // driver's FidelityFX Super Resolution and FidelityFX Frame Generation Upgrade switches
        // (I3DSettings3.h). One setting of each for the whole PC.
        // ADLX has no per-application surface in either version checked here (2.0.0.125's headers,
        // the 1.5.0 driver's own): IADLXSystem2::GetApplications lists the applications running
        // (pid, name, path), read only, and nothing registers a title in a game profile. So the
        // launcher cannot hook the driver to a title; what it can do is show the driver's state and
        // keep two frame generations from running at once (`quiet`).
        internal static string Dump(bool quiet)
        {
            var dll = LoadLibrary("amdadlx64.dll");
            if (dll == IntPtr.Zero) return "adlx=none (amdadlx64.dll is not installed)";
            var query = GetProcAddress(dll, "ADLXQueryFullVersion");
            var init = GetProcAddress(dll, "ADLXInitialize");
            var term = GetProcAddress(dll, "ADLXTerminate");
            if (query == IntPtr.Zero || init == IntPtr.Zero || term == IntPtr.Zero) return "adlx=no entry points";
            ulong version;
            if (((QueryFullVersionFn)Marshal.GetDelegateForFunctionPointer(query, typeof(QueryFullVersionFn)))(out version) != Ok)
                return "adlx=version refused";
            var text = "adlx=" + ((version >> 48) & 0xFFFF) + "." + ((version >> 32) & 0xFFFF) + "." + ((version >> 16) & 0xFFFF);
            IntPtr system;
            int r = ((InitializeFn)Marshal.GetDelegateForFunctionPointer(init, typeof(InitializeFn)))(version, out system);
            if ((r != Ok && r != 2) || system == IntPtr.Zero) return text + ";adlx-init=" + r;
            IntPtr services = IntPtr.Zero, services1 = IntPtr.Zero, services3 = IntPtr.Zero;
            IntPtr afmf = IntPtr.Zero, fsr = IntPtr.Zero, fgu = IntPtr.Zero, list = IntPtr.Zero;
            try
            {
                string gpu;
                var card = Gpu(system, out list, out gpu);
                if (gpu != null) text += ";gpu=" + gpu;
                if (Slot<GetOut>(system, 7)(system, out services) != Ok || services == IntPtr.Zero)
                    return text + ";3d-settings=absent";
                if (Slot<QueryInterfaceFn>(services, 2)(services, "IADLX3DSettingsServices1", out services1) != Ok || services1 == IntPtr.Zero)
                    return text + ";afmf=not-this-driver";
                if (Slot<GetOut>(services1, 17)(services1, out afmf) != Ok || afmf == IntPtr.Zero)
                    return text + ";afmf=absent";
                // The frame generations this start does not use, off: AFMF, or the frames would
                // be made twice (the driver's own FSR frame generation upgrade below, the same).
                if (quiet) Slot<SetBool>(afmf, 5)(afmf, 0);
                text += ";afmf=" + Switch(afmf);
                var surface = Slot<QueryInterfaceFn>(services, 2)(services, "IADLX3DSettingsServices3", out services3) == Ok && services3 != IntPtr.Zero;
                if (!surface)
                {
                    text += ";driver-fsr=not-this-driver";
                    return text;
                }
                if (card == IntPtr.Zero)
                {
                    text += ";driver-fsr=in-this-driver, per-card values not read (no GPU handle)";
                    return text;
                }
                Slot<GetGpuOut>(services3, 19).Invoke(services3, card, out fsr);
                Slot<GetGpuOut>(services3, 20).Invoke(services3, card, out fgu);
                if (quiet && fgu != IntPtr.Zero) Slot<SetBool>(fgu, 7)(fgu, 0);
                text += ";driver-fsr-upscaling=" + Switch(fsr);
                text += ";driver-fsr-framegen=" + Switch(fgu);
                var state = Switch(fgu);
                if (state == "on" || state == "off")
                {
                    uint ratio;
                    if (Slot<GetUInt>(fgu, 4)(fgu, out ratio) == Ok) text += ";ratio=" + (ratio == 1 ? "2x" : "unknown");
                }
                return text;
            }
            finally
            {
                Release(afmf); Release(fsr); Release(fgu); Release(services3); Release(services1); Release(services); Release(list);
                ((TerminateFn)Marshal.GetDelegateForFunctionPointer(term, typeof(TerminateFn)))();
            }
        }

        /// From the launcher: the same lines, in a child process (`--adlx report` or `--adlx quiet`).
        internal static string View(bool quiet)
        {
            try
            {
                var psi = new ProcessStartInfo(Process.GetCurrentProcess().MainModule.FileName, quiet ? "--adlx quiet" : "--adlx report")
                    { UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true };
                using (var p = Process.Start(psi))
                {
                    var text = p.StandardOutput.ReadToEnd().Trim();
                    if (!p.WaitForExit(15000)) { try { p.Kill(); } catch (Exception) { } return "adlx=did not answer"; }
                    return text.Length > 0 ? text : "adlx=stopped (code 0x" + p.ExitCode.ToString("X") + ")";
                }
            }
            catch (Exception e) { return "adlx=" + e.Message; }
        }
    }
}
