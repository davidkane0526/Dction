// DKMaterial 的噪点与玻璃边缘贴图 + 归还显存的接口。
// 玻璃每改一次大小就重画几张整窗大小的贴图，旧贴图要等 D3D 设备下次提交才真正释放；
// 窗口一隐藏就不再提交，几百 MB 会一直占着。设备是 NoiseSurface.cpp 的内部变量，
// 因此用包含该文件的本文件替换它，并在创建时记下设备。
#include "src/MaterialInternal.h"
#include <d2d1_3.h>
#include <d3d11.h>
#include <dxgi1_6.h>

namespace {

thread_local Microsoft::WRL::ComPtr<ID2D1Device> t_device;

HRESULT recordD2DDevice(IDXGIDevice* dxgi, const D2D1_CREATION_PROPERTIES* props,
                        ID2D1Device** out) noexcept {
    const HRESULT hr = D2D1CreateDevice(dxgi, props, out);
    if (SUCCEEDED(hr)) t_device = *out;
    return hr;
}

} // namespace

#define D2D1CreateDevice recordD2DDevice
#define makeBevelShadeBrush drawBevelShadeBrush
#include "src/NoiseSurface.cpp"
#undef makeBevelShadeBrush
#undef D2D1CreateDevice

// 释放本线程已经不用的贴图和缓存。光提交不够，驱动会留着备用，要 Trim 才还回去。
extern "C" void dction_material_trim() noexcept {
    if (!t_device) return;
    Microsoft::WRL::ComPtr<ID2D1Device2> d2d;
    Microsoft::WRL::ComPtr<IDXGIDevice> dxgi;
    if (FAILED(t_device.As(&d2d)) || FAILED(d2d->GetDxgiDevice(&dxgi))) return;
    t_device->ClearResources(0);
    Microsoft::WRL::ComPtr<ID3D11Device> d3d;
    if (SUCCEEDED(dxgi.As(&d3d))) {
        Microsoft::WRL::ComPtr<ID3D11DeviceContext> context;
        d3d->GetImmediateContext(&context);
        context->Flush();
    }
    Microsoft::WRL::ComPtr<IDXGIDevice3> dxgi3;
    if (SUCCEEDED(dxgi.As(&dxgi3))) dxgi3->Trim();
}

namespace dk::material::detail {

// 每画一张都有一份同样大小的临时副本，画完就清掉。
comp::CompositionSurfaceBrush makeBevelShadeBrush(comp::Compositor const& compositor, UINT w, UINT h,
                                                  float radiusPx, float bevelPx, float lightAngleDeg,
                                                  const BevelShading& sh, int kind, int side) noexcept {
    auto brush = drawBevelShadeBrush(compositor, w, h, radiusPx, bevelPx, lightAngleDeg, sh, kind, side);
    if (kind == 0 || kind == 2) dction_material_trim(); // 只有这两种是整窗大小
    return brush;
}

} // namespace dk::material::detail
