// DKMaterial v1.3.1 的 C 接口 + 玻璃样式（上游 1.3.1 只有 C++ 接口）。
// 若上游后续提供官方 dkm_set_glass_style_* C 导出，可删除 native/ 并改用官方导出。
#include "adapters/CAbiBridge.cpp"

extern "C" int32_t DKM_CALL dction_set_glass_style(uintptr_t hwnd, float thickness,
                                                   uint32_t accentRgb, float accent,
                                                   float fill) noexcept {
    return withSession(hwnd, true, [&](MaterialSession& s) -> HRESULT {
        GlassStyleV1 style{};
        style.thickness = thickness;
        style.accentRgb = accentRgb;
        style.accent = accent;
        style.fill = fill;
        if (s.setGlassStyle(style)) return S_OK;
        const HRESULT hr = detail::getLastError();
        return FAILED(hr) ? hr : E_FAIL;
    });
}

extern "C" int32_t DKM_CALL dction_clear_glass_style(uintptr_t hwnd) noexcept {
    return withSession(hwnd, true, [&](MaterialSession& s) -> HRESULT {
        if (s.clearGlassStyle()) return S_OK;
        const HRESULT hr = detail::getLastError();
        return FAILED(hr) ? hr : E_FAIL;
    });
}

// 玻璃特效是否已编译完成；编译完之前伴生玻璃不画任何内容。没有会话时视为就绪。
extern "C" int32_t DKM_CALL dction_material_ready(uintptr_t hwnd) noexcept {
    bool ready = true;
    withSession(hwnd, false, [&](MaterialSession& s) -> HRESULT {
        ready = s.ready();
        return S_OK;
    });
    return ready ? 1 : 0;
}

// 面板背后的伴生玻璃窗口；DWM 直接绘制的材质没有这个窗口，返回 0。
extern "C" uintptr_t DKM_CALL dction_material_host(uintptr_t hwnd) noexcept {
    uintptr_t host = 0;
    withSession(hwnd, false, [&](MaterialSession& s) -> HRESULT {
        host = s.hostHwnd();
        return S_OK;
    });
    return host;
}
