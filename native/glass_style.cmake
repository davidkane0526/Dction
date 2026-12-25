# 由 build.rs 经 CMAKE_PROJECT_DKMaterial_INCLUDE 注入，不改动子模块本身。
# DKMaterial 1.3.3 的玻璃样式与 ready() 只有 C++ 接口，而 C 接口会话表是 CAbiBridge.cpp 内部变量，
# 因此用包含该文件的 glass_style_bridge.cpp 替换它，在同一编译单元里补充 C 导出。
# NoiseSurface.cpp 同理：图形设备是它的内部变量，noise_surface_bridge.cpp 补上归还显存的接口。
set(DCTION_NATIVE_DIR "${CMAKE_CURRENT_LIST_DIR}")
function(dction_add_glass_style_bridge)
  get_target_property(sources DKMaterial SOURCES)
  list(LENGTH sources before)
  list(FILTER sources EXCLUDE REGEX "(adapters/CAbiBridge|src/NoiseSurface)\\.cpp$")
  list(LENGTH sources after)
  math(EXPR replaced "${before} - ${after}")
  if(NOT replaced EQUAL 2)
    message(FATAL_ERROR "DKMaterial 的 CAbiBridge.cpp 或 NoiseSurface.cpp 已变动，请更新 native/glass_style.cmake")
  endif()
  set_property(TARGET DKMaterial PROPERTY SOURCES ${sources}
    "${DCTION_NATIVE_DIR}/glass_style_bridge.cpp" "${DCTION_NATIVE_DIR}/noise_surface_bridge.cpp")
  target_include_directories(DKMaterial PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}")
endfunction()
cmake_language(DEFER CALL dction_add_glass_style_bridge)
