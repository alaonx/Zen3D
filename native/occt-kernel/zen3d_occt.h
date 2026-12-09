#pragma once

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#if defined(_WIN32)
  #if defined(ZEN3D_OCCT_EXPORTS)
    #define ZEN3D_API __declspec(dllexport)
  #else
    #define ZEN3D_API __declspec(dllimport)
  #endif
#else
  #define ZEN3D_API __attribute__((visibility("default")))
#endif

#define ZEN3D_OCCT_ABI_VERSION 1u

typedef struct OcctFaceInfo {
    uint32_t tri_start;
    uint32_t tri_count;
    float color[4];
    /* 0=Freeform, 1=Plane, 2=Cylinder, 3=Cone, 4=Sphere, 5=Torus */
    uint32_t surface_kind;
    double params[8];
    double area_mm2;
} OcctFaceInfo;

typedef struct OcctEdgeInfo {
    uint32_t point_start;
    uint32_t point_count;
    /* 0=Line, 1=Circle, 2=Curve */
    uint32_t kind;
    double params[7];
    double length_mm;
} OcctEdgeInfo;

typedef struct OcctPartView {
    const char* name;
    const float (*positions)[3];
    uint32_t vertex_count;
    const float (*normals)[3];
    const uint32_t* indices;
    uint32_t index_count;
    const OcctFaceInfo* faces;
    uint32_t face_count;
    const float (*edge_points)[3];
    uint32_t edge_point_count;
    const OcctEdgeInfo* edges;
    uint32_t edge_count;
    float default_color[4];
    float bounds_min[3];
    float bounds_max[3];
    double volume_mm3;
    double surface_area_mm2;
    double center_of_mass[3];
    uint8_t is_solid_volume;
} OcctPartView;

typedef struct OcctNodeView {
    const char* name;
    int32_t parent_index;
    int32_t part_index;
    float local_matrix[16];
} OcctNodeView;

typedef struct OcctSceneView {
    uint32_t abi_version;
    const OcctPartView* parts;
    uint32_t part_count;
    const OcctNodeView* nodes;
    uint32_t node_count;
} OcctSceneView;

ZEN3D_API const char* zen3d_occt_version(void);
ZEN3D_API int32_t zen3d_occt_load_file(
    const char* path_utf8,
    double linear_deflection,
    double angular_deflection,
    void** out_handle
);
ZEN3D_API int32_t zen3d_occt_get_scene(const void* handle, OcctSceneView* out_view);
ZEN3D_API void zen3d_occt_free_scene(void* handle);
ZEN3D_API const char* zen3d_occt_last_error(void);

#ifdef __cplusplus
}
#endif
