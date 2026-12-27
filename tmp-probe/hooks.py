# 临时诊断：给源码加上模拟开关，不改动正常行为。
import sys
def sub(p, pairs):
    s = open(p, encoding='utf-8').read()
    for a, b in pairs:
        assert a in s, (p, a)
        s = s.replace(a, b, 1)
    open(p, 'w', encoding='utf-8', newline='').write(s)
sub('src/ui/first_frame.rs', [
 ('    fn with<R>(window', '    pub fn test_env(name: &str) -> Option<u64> {\n        std::env::var(name).ok()?.parse().ok()\n    }\n\n    fn with<R>(window'),
 ('                SetWindowLongPtrW(glass as HWND, GWLP_HWNDPARENT, null_mut::<u8>() as isize);\n',
  '                SetWindowLongPtrW(glass as HWND, GWLP_HWNDPARENT, null_mut::<u8>() as isize);\n                if test_env("DCTION_TEST_STUCK") == Some(1) {\n                    cloak(glass, true);\n                }\n'),
])
sub('src/ui/window.rs', [
 ('            SetForegroundWindow(hwnd);\n        }\n', '            SetForegroundWindow(hwnd);\n        }\n        if let Some(n) = first_frame::test_env("DCTION_TEST_IME") {\n            std::thread::sleep(Duration::from_millis(n));\n        }\n'),
 ('    fn heal(&mut self) {\n', '    fn heal(&mut self) {\n        if first_frame::test_env("DCTION_TEST_NOHEAL") == Some(1) {\n            return;\n        }\n'),
])
