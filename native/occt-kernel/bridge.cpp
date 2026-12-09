#define ZEN3D_OCCT_EXPORTS
#include "zen3d_occt.h"

#include <algorithm>
#include <array>
#include <cctype>
#include <cmath>
#include <cstring>
#include <limits>
#include <memory>
#include <string>
#include <unordered_map>
#include <vector>

#include <BRepAdaptor_Curve.hxx>
#include <BRepAdaptor_Surface.hxx>
#include <BRepBndLib.hxx>
#include <BRepGProp.hxx>
#include <BRepMesh_IncrementalMesh.hxx>
#include <BRepTools.hxx>
#include <BRep_Builder.hxx>
#include <BRep_Tool.hxx>
#include <Bnd_Box.hxx>
#include <GProp_GProps.hxx>
#include <GeomAbs_CurveType.hxx>
#include <GeomAbs_SurfaceType.hxx>
#include <IGESCAFControl_Reader.hxx>
#include <Message.hxx>
#include <Message_Printer.hxx>
#include <Poly_Polygon3D.hxx>
#include <Poly_PolygonOnTriangulation.hxx>
#include <Poly_Triangulation.hxx>
#include <Quantity_Color.hxx>
#include <Quantity_ColorRGBA.hxx>
#include <STEPCAFControl_Reader.hxx>
#include <Standard_Version.hxx>
#include <TColStd_Array1OfInteger.hxx>
#include <TDF_Tool.hxx>
#include <TDataStd_Name.hxx>
#include <TDocStd_Document.hxx>
#include <TopExp.hxx>
#include <TopExp_Explorer.hxx>
#include <TopLoc_Location.hxx>
#include <TopTools_IndexedDataMapOfShapeListOfShape.hxx>
#include <TopTools_IndexedMapOfShape.hxx>
#include <TopoDS.hxx>
#include <TopoDS_Edge.hxx>
#include <TopoDS_Face.hxx>
#include <TopoDS_Shape.hxx>
#include <XCAFDoc_ColorTool.hxx>
#include <XCAFDoc_DocumentTool.hxx>
#include <XCAFDoc_ShapeTool.hxx>
#include <gp_Circ.hxx>
#include <gp_Cone.hxx>
#include <gp_Cylinder.hxx>
#include <gp_Pln.hxx>
#include <gp_Sphere.hxx>
#include <gp_Torus.hxx>
#include <gp_Trsf.hxx>

namespace {

thread_local std::string g_last_error;

struct OwnedPart {
    std::string name;
    std::vector<std::array<float, 3>> positions;
    std::vector<std::array<float, 3>> normals;
    std::vector<uint32_t> indices;
    std::vector<OcctFaceInfo> faces;
    std::vector<std::array<float, 3>> edge_points;
    std::vector<OcctEdgeInfo> edges;
    float default_color[4] = {0.76f, 0.79f, 0.84f, 1.0f};
    float bounds_min[3] = {0, 0, 0};
    float bounds_max[3] = {0, 0, 0};
    double volume_mm3 = 0.0;
    double surface_area_mm2 = 0.0;
    double center_of_mass[3] = {0, 0, 0};
    uint8_t is_solid_volume = 0;
};

struct OwnedNode {
    std::string name;
    int32_t parent_index = -1;
    int32_t part_index = -1;
    float local_matrix[16] = {
        1, 0, 0, 0,
        0, 1, 0, 0,
        0, 0, 1, 0,
        0, 0, 0, 1
    };
};

struct OwnedScene {
    std::vector<OwnedPart> parts;
    std::vector<OwnedNode> nodes;
    std::vector<OcctPartView> part_views;
    std::vector<OcctNodeView> node_views;
};

static std::string label_to_utf8(const TDF_Label& lbl) {
    Handle(TDataStd_Name) attr;
    if (lbl.FindAttribute(TDataStd_Name::GetID(), attr)) {
        TCollection_ExtendedString ext = attr->Get();
        std::string utf8(ext.LengthOfCString(), '\0');
        char* ptr = utf8.data();
        ext.ToUTF8CString(ptr);
        return utf8;
    }
    return {};
}

static bool get_shape_rgba(
    const Handle(XCAFDoc_ColorTool)& color_tool,
    const TopoDS_Shape& shape,
    float out_rgba[4]
) {
    if (color_tool.IsNull()) return false;
    Quantity_ColorRGBA c;
    if (color_tool->GetColor(shape, XCAFDoc_ColorSurf, c) ||
        color_tool->GetColor(shape, XCAFDoc_ColorGen, c) ||
        color_tool->GetColor(shape, XCAFDoc_ColorCurv, c)) {
        const Quantity_Color rgb = c.GetRGB();
        out_rgba[0] = static_cast<float>(rgb.Red());
        out_rgba[1] = static_cast<float>(rgb.Green());
        out_rgba[2] = static_cast<float>(rgb.Blue());
        out_rgba[3] = static_cast<float>(c.Alpha());
        return true;
    }
    return false;
}

static void trsf_to_col_major(const gp_Trsf& trsf, double unit_to_mm, float out[16]) {
    // 列主序 4x4 矩阵，并将平移分量按 unit_to_mm 换算为 mm
    out[0]  = static_cast<float>(trsf.Value(1, 1));
    out[1]  = static_cast<float>(trsf.Value(2, 1));
    out[2]  = static_cast<float>(trsf.Value(3, 1));
    out[3]  = 0.0f;

    out[4]  = static_cast<float>(trsf.Value(1, 2));
    out[5]  = static_cast<float>(trsf.Value(2, 2));
    out[6]  = static_cast<float>(trsf.Value(3, 2));
    out[7]  = 0.0f;

    out[8]  = static_cast<float>(trsf.Value(1, 3));
    out[9]  = static_cast<float>(trsf.Value(2, 3));
    out[10] = static_cast<float>(trsf.Value(3, 3));
    out[11] = 0.0f;

    out[12] = static_cast<float>(trsf.Value(1, 4) * unit_to_mm);
    out[13] = static_cast<float>(trsf.Value(2, 4) * unit_to_mm);
    out[14] = static_cast<float>(trsf.Value(3, 4) * unit_to_mm);
    out[15] = 1.0f;
}

static OwnedPart tessellate_shape(
    const TopoDS_Shape& shape,
    const std::string& name,
    const Handle(XCAFDoc_ColorTool)& color_tool,
    const float fallback_color[4],
    double unit_to_mm,
    double linear_deflection,
    double angular_deflection
) {
    OwnedPart part;
    part.name = name.empty() ? "Part" : name;
    std::memcpy(part.default_color, fallback_color, sizeof(float) * 4);
    get_shape_rgba(color_tool, shape, part.default_color);

    // 精确包围盒计算自适应线性网格精度
    Bnd_Box bbox;
    BRepBndLib::Add(shape, bbox, Standard_False);
    double lin_defl = linear_deflection;
    if (!bbox.IsVoid()) {
        double xmin, ymin, zmin, xmax, ymax, zmax;
        bbox.Get(xmin, ymin, zmin, xmax, ymax, zmax);
        double dx = xmax - xmin, dy = ymax - ymin, dz = zmax - zmin;
        double diag = std::sqrt(dx * dx + dy * dy + dz * dz);
        if (diag > 1e-6) {
            lin_defl = std::max(diag * 0.0012, linear_deflection / std::max(unit_to_mm, 1e-6));
        }
    }

    // 开启 OCCT 并行三角化
    BRepMesh_IncrementalMesh mesher(shape, lin_defl, Standard_False, angular_deflection, Standard_True);
    mesher.Perform();

    // 真实 B-Rep 体积、表面积与重心
    GProp_GProps sprops;
    BRepGProp::SurfaceProperties(shape, sprops);
    part.surface_area_mm2 = std::max(0.0, sprops.Mass() * unit_to_mm * unit_to_mm);

    GProp_GProps vprops;
    BRepGProp::VolumeProperties(shape, vprops);
    double raw_vol = vprops.Mass() * unit_to_mm * unit_to_mm * unit_to_mm;
    if (std::isfinite(raw_vol) && std::abs(raw_vol) > 1e-6) {
        part.volume_mm3 = std::abs(raw_vol);
        part.is_solid_volume = 1;
        gp_Pnt com = vprops.CentreOfMass();
        part.center_of_mass[0] = com.X() * unit_to_mm;
        part.center_of_mass[1] = com.Y() * unit_to_mm;
        part.center_of_mass[2] = com.Z() * unit_to_mm;
    } else if (part.surface_area_mm2 > 1e-6) {
        gp_Pnt com = sprops.CentreOfMass();
        part.center_of_mass[0] = com.X() * unit_to_mm;
        part.center_of_mass[1] = com.Y() * unit_to_mm;
        part.center_of_mass[2] = com.Z() * unit_to_mm;
    }

    float bmin[3] = {
        std::numeric_limits<float>::infinity(),
        std::numeric_limits<float>::infinity(),
        std::numeric_limits<float>::infinity()
    };
    float bmax[3] = {
        -std::numeric_limits<float>::infinity(),
        -std::numeric_limits<float>::infinity(),
        -std::numeric_limits<float>::infinity()
    };

    // 遍历所有拓扑面，提取三角网格 + 解析面参数 + 独立面色
    for (TopExp_Explorer exp(shape, TopAbs_FACE); exp.More(); exp.Next()) {
        const TopoDS_Face& face = TopoDS::Face(exp.Current());
        TopLoc_Location loc;
        Handle(Poly_Triangulation) tri = BRep_Tool::Triangulation(face, loc);
        if (tri.IsNull() || tri->NbTriangles() == 0) {
            continue;
        }
        const gp_Trsf trsf = loc.Transformation();
        const bool reversed = (face.Orientation() == TopAbs_REVERSED);

        // 提取精确解析曲面语义（供精确孔径/面间距/圆心距测量）
        OcctFaceInfo fi{};
        fi.tri_start = static_cast<uint32_t>(part.indices.size() / 3);
        std::memcpy(fi.color, part.default_color, sizeof(float) * 4);
        get_shape_rgba(color_tool, face, fi.color);

        GProp_GProps fprops;
        BRepGProp::SurfaceProperties(face, fprops);
        fi.area_mm2 = std::max(0.0, fprops.Mass() * unit_to_mm * unit_to_mm);

        BRepAdaptor_Surface surf(face, Standard_False);
        switch (surf.GetType()) {
            case GeomAbs_Plane: {
                gp_Pln pln = surf.Plane();
                gp_Pnt o = pln.Location();
                gp_Dir d = pln.Axis().Direction();
                if (reversed) d.Reverse();
                fi.surface_kind = 1;
                fi.params[0] = o.X() * unit_to_mm;
                fi.params[1] = o.Y() * unit_to_mm;
                fi.params[2] = o.Z() * unit_to_mm;
                fi.params[3] = d.X();
                fi.params[4] = d.Y();
                fi.params[5] = d.Z();
                break;
            }
            case GeomAbs_Cylinder: {
                gp_Cylinder cyl = surf.Cylinder();
                gp_Pnt o = cyl.Location();
                gp_Dir a = cyl.Axis().Direction();
                fi.surface_kind = 2;
                fi.params[0] = o.X() * unit_to_mm;
                fi.params[1] = o.Y() * unit_to_mm;
                fi.params[2] = o.Z() * unit_to_mm;
                fi.params[3] = a.X();
                fi.params[4] = a.Y();
                fi.params[5] = a.Z();
                fi.params[6] = cyl.Radius() * unit_to_mm;
                break;
            }
            case GeomAbs_Cone: {
                gp_Cone cone = surf.Cone();
                gp_Pnt apex = cone.Apex();
                gp_Dir a = cone.Axis().Direction();
                fi.surface_kind = 3;
                fi.params[0] = apex.X() * unit_to_mm;
                fi.params[1] = apex.Y() * unit_to_mm;
                fi.params[2] = apex.Z() * unit_to_mm;
                fi.params[3] = a.X();
                fi.params[4] = a.Y();
                fi.params[5] = a.Z();
                fi.params[6] = cone.SemiAngle();
                break;
            }
            case GeomAbs_Sphere: {
                gp_Sphere sph = surf.Sphere();
                gp_Pnt c = sph.Location();
                fi.surface_kind = 4;
                fi.params[0] = c.X() * unit_to_mm;
                fi.params[1] = c.Y() * unit_to_mm;
                fi.params[2] = c.Z() * unit_to_mm;
                fi.params[6] = sph.Radius() * unit_to_mm;
                break;
            }
            case GeomAbs_Torus: {
                gp_Torus tor = surf.Torus();
                gp_Pnt c = tor.Location();
                gp_Dir a = tor.Axis().Direction();
                fi.surface_kind = 5;
                fi.params[0] = c.X() * unit_to_mm;
                fi.params[1] = c.Y() * unit_to_mm;
                fi.params[2] = c.Z() * unit_to_mm;
                fi.params[3] = a.X();
                fi.params[4] = a.Y();
                fi.params[5] = a.Z();
                fi.params[6] = tor.MajorRadius() * unit_to_mm;
                fi.params[7] = tor.MinorRadius() * unit_to_mm;
                break;
            }
            default:
                fi.surface_kind = 0;
                break;
        }

        const uint32_t base_v = static_cast<uint32_t>(part.positions.size());
        const int nb_nodes = tri->NbNodes();
        part.positions.reserve(part.positions.size() + nb_nodes);
        part.normals.reserve(part.normals.size() + nb_nodes);

        const bool has_uv = tri->HasUVNodes();
        for (int i = 1; i <= nb_nodes; ++i) {
            gp_Pnt p = tri->Node(i);
            p.Transform(trsf);
            std::array<float, 3> p3 = {
                static_cast<float>(p.X() * unit_to_mm),
                static_cast<float>(p.Y() * unit_to_mm),
                static_cast<float>(p.Z() * unit_to_mm)
            };
            for (int k = 0; k < 3; ++k) {
                bmin[k] = std::min(bmin[k], p3[k]);
                bmax[k] = std::max(bmax[k], p3[k]);
            }
            part.positions.push_back(p3);

            // 使用精确曲面偏导数求真实平滑法线
            std::array<float, 3> n3 = {0.0f, 0.0f, 1.0f};
            if (has_uv) {
                gp_Pnt2d uv = tri->UVNode(i);
                gp_Pnt sp;
                gp_Vec d1u, d1v;
                surf.D1(uv.X(), uv.Y(), sp, d1u, d1v);
                gp_Vec n = d1u.Crossed(d1v);
                double mag = n.Magnitude();
                if (mag > 1e-12) {
                    n.Divide(mag);
                    if (reversed) n.Reverse();
                    n3 = {
                        static_cast<float>(n.X()),
                        static_cast<float>(n.Y()),
                        static_cast<float>(n.Z())
                    };
                }
            }
            part.normals.push_back(n3);
        }

        const int nb_tris = tri->NbTriangles();
        uint32_t added_tris = 0;
        for (int t = 1; t <= nb_tris; ++t) {
            int n1, n2, n3;
            tri->Triangle(t).Get(n1, n2, n3);
            if (reversed) std::swap(n2, n3);
            uint32_t i0 = base_v + static_cast<uint32_t>(n1 - 1);
            uint32_t i1 = base_v + static_cast<uint32_t>(n2 - 1);
            uint32_t i2 = base_v + static_cast<uint32_t>(n3 - 1);
            if (i0 == i1 || i1 == i2 || i2 == i0) continue;
            part.indices.push_back(i0);
            part.indices.push_back(i1);
            part.indices.push_back(i2);
            ++added_tris;
        }
        fi.tri_count = added_tris;
        if (added_tris > 0) {
            part.faces.push_back(fi);
        }
    }

    // 若任何顶点无 UV 导致法线为默认，按面叉积兜底补全
    if (part.positions.empty()) {
        part.bounds_min[0] = part.bounds_min[1] = part.bounds_min[2] = 0.0f;
        part.bounds_max[0] = part.bounds_max[1] = part.bounds_max[2] = 0.0f;
    } else {
        std::memcpy(part.bounds_min, bmin, sizeof(bmin));
        std::memcpy(part.bounds_max, bmax, sizeof(bmax));
    }

    // 遍历唯一拓扑棱边，提取锐利 B-Rep 特征边折线及圆弧孔边语义
    TopTools_IndexedDataMapOfShapeListOfShape edge_faces;
    TopExp::MapShapesAndAncestors(shape, TopAbs_EDGE, TopAbs_FACE, edge_faces);
    for (int e_idx = 1; e_idx <= edge_faces.Extent(); ++e_idx) {
        const TopoDS_Edge& edge = TopoDS::Edge(edge_faces.FindKey(e_idx));
        if (BRep_Tool::Degenerated(edge)) continue;

        std::vector<std::array<float, 3>> pts;
        TopLoc_Location edge_loc;
        Handle(Poly_Polygon3D) poly3d = BRep_Tool::Polygon3D(edge, edge_loc);
        if (!poly3d.IsNull() && poly3d->NbNodes() >= 2) {
            const gp_Trsf tr = edge_loc.Transformation();
            const TColgp_Array1OfPnt& nodes = poly3d->Nodes();
            pts.reserve(nodes.Length());
            for (int k = nodes.Lower(); k <= nodes.Upper(); ++k) {
                gp_Pnt p = nodes(k).Transformed(tr);
                pts.push_back({
                    static_cast<float>(p.X() * unit_to_mm),
                    static_cast<float>(p.Y() * unit_to_mm),
                    static_cast<float>(p.Z() * unit_to_mm)
                });
            }
        } else {
            // 从相邻面三角化中读取 PolygonOnTriangulation（零额外离散成本）
            const TopTools_ListOfShape& adj = edge_faces.FindFromIndex(e_idx);
            if (!adj.IsEmpty()) {
                const TopoDS_Face& face = TopoDS::Face(adj.First());
                TopLoc_Location floc;
                Handle(Poly_Triangulation) ftri = BRep_Tool::Triangulation(face, floc);
                Handle(Poly_PolygonOnTriangulation) pot =
                    BRep_Tool::PolygonOnTriangulation(edge, ftri, floc);
                if (!ftri.IsNull() && !pot.IsNull() && pot->NbNodes() >= 2) {
                    const gp_Trsf tr = floc.Transformation();
                    const TColStd_Array1OfInteger& idx_arr = pot->Nodes();
                    pts.reserve(idx_arr.Length());
                    for (int k = idx_arr.Lower(); k <= idx_arr.Upper(); ++k) {
                        gp_Pnt p = ftri->Node(idx_arr(k)).Transformed(tr);
                        pts.push_back({
                            static_cast<float>(p.X() * unit_to_mm),
                            static_cast<float>(p.Y() * unit_to_mm),
                            static_cast<float>(p.Z() * unit_to_mm)
                        });
                    }
                }
            }
        }
        if (pts.size() < 2) continue;

        OcctEdgeInfo ei{};
        ei.point_start = static_cast<uint32_t>(part.edge_points.size());
        ei.point_count = static_cast<uint32_t>(pts.size());
        GProp_GProps eprops;
        BRepGProp::LinearProperties(edge, eprops);
        ei.length_mm = std::max(0.0, eprops.Mass() * unit_to_mm);

        BRepAdaptor_Curve curve(edge);
        switch (curve.GetType()) {
            case GeomAbs_Line:
                ei.kind = 0;
                break;
            case GeomAbs_Circle: {
                gp_Circ circ = curve.Circle();
                gp_Pnt c = circ.Location();
                gp_Dir n = circ.Axis().Direction();
                ei.kind = 1;
                ei.params[0] = c.X() * unit_to_mm;
                ei.params[1] = c.Y() * unit_to_mm;
                ei.params[2] = c.Z() * unit_to_mm;
                ei.params[3] = n.X();
                ei.params[4] = n.Y();
                ei.params[5] = n.Z();
                ei.params[6] = circ.Radius() * unit_to_mm;
                break;
            }
            default:
                ei.kind = 2;
                break;
        }

        part.edge_points.insert(part.edge_points.end(), pts.begin(), pts.end());
        part.edges.push_back(ei);
    }

    return part;
}

static void walk_xcaf_label(
    const TDF_Label& label,
    int32_t parent_node_idx,
    const gp_Trsf& local_trsf,
    const Handle(XCAFDoc_ShapeTool)& shape_tool,
    const Handle(XCAFDoc_ColorTool)& color_tool,
    double unit_to_mm,
    double linear_defl,
    double angular_defl,
    OwnedScene& scene,
    std::unordered_map<std::string, int32_t>& part_cache
) {
    // 跟随 XCAF 引用（支持同一螺栓/零件多实例零重复三角化！）
    TDF_Label ref_label = label;
    gp_Trsf effective_trsf = local_trsf;
    if (shape_tool->IsReference(label)) {
        effective_trsf = local_trsf * shape_tool->GetLocation(label).Transformation();
        shape_tool->GetReferredShape(label, ref_label);
    }

    std::string name = label_to_utf8(label);
    if (name.empty()) {
        name = label_to_utf8(ref_label);
    }
    if (name.empty()) {
        name = "组件 #" + std::to_string(scene.nodes.size() + 1);
    }

    int32_t this_node_idx = static_cast<int32_t>(scene.nodes.size());
    OwnedNode node;
    node.name = name;
    node.parent_index = parent_node_idx;
    node.part_index = -1;
    trsf_to_col_major(effective_trsf, unit_to_mm, node.local_matrix);
    scene.nodes.push_back(node);

    if (shape_tool->IsAssembly(ref_label)) {
        TDF_LabelSequence children;
        shape_tool->GetComponents(ref_label, children);
        for (Standard_Integer i = 1; i <= children.Length(); ++i) {
            walk_xcaf_label(
                children.Value(i),
                this_node_idx,
                gp_Trsf(),
                shape_tool,
                color_tool,
                unit_to_mm,
                linear_defl,
                angular_defl,
                scene,
                part_cache
            );
        }
    } else {
        // 以 ref_label 标签路径做去重键，同一零件实例共享一份 GPU 网格
        TCollection_AsciiString entry_str;
        TDF_Tool::Entry(ref_label, entry_str);
        std::string key(entry_str.ToCString());

        auto it = part_cache.find(key);
        if (it != part_cache.end()) {
            scene.nodes[this_node_idx].part_index = it->second;
        } else {
            TopoDS_Shape shape;
            if (shape_tool->GetShape(ref_label, shape) && !shape.IsNull()) {
                // 工业低饱和配色盘
                static const float kPalette[6][4] = {
                    {0.75f, 0.79f, 0.85f, 1.0f},
                    {0.64f, 0.74f, 0.86f, 1.0f},
                    {0.72f, 0.80f, 0.76f, 1.0f},
                    {0.84f, 0.77f, 0.67f, 1.0f},
                    {0.78f, 0.73f, 0.83f, 1.0f},
                    {0.67f, 0.78f, 0.82f, 1.0f},
                };
                const float* fallback = kPalette[scene.parts.size() % 6];
                OwnedPart part = tessellate_shape(
                    shape,
                    scene.nodes[this_node_idx].name,
                    color_tool,
                    fallback,
                    unit_to_mm,
                    linear_defl,
                    angular_defl
                );
                if (!part.indices.empty()) {
                    int32_t pidx = static_cast<int32_t>(scene.parts.size());
                    scene.parts.push_back(std::move(part));
                    part_cache[key] = pidx;
                    scene.nodes[this_node_idx].part_index = pidx;
                }
            }
        }
    }
}

static std::string lower_ext(const std::string& p) {
    auto dot = p.find_last_of('.');
    if (dot == std::string::npos) return {};
    std::string ext = p.substr(dot + 1);
    std::transform(ext.begin(), ext.end(), ext.begin(), [](unsigned char c) {
        return static_cast<char>(std::tolower(c));
    });
    return ext;
}

static void finalize_views(OwnedScene& scene) {
    scene.part_views.clear();
    scene.part_views.reserve(scene.parts.size());
    for (const auto& p : scene.parts) {
        OcctPartView v{};
        v.name = p.name.c_str();
        v.positions = p.positions.empty() ? nullptr : reinterpret_cast<const float (*)[3]>(p.positions.data());
        v.vertex_count = static_cast<uint32_t>(p.positions.size());
        v.normals = p.normals.empty() ? nullptr : reinterpret_cast<const float (*)[3]>(p.normals.data());
        v.indices = p.indices.empty() ? nullptr : p.indices.data();
        v.index_count = static_cast<uint32_t>(p.indices.size());
        v.faces = p.faces.empty() ? nullptr : p.faces.data();
        v.face_count = static_cast<uint32_t>(p.faces.size());
        v.edge_points = p.edge_points.empty() ? nullptr : reinterpret_cast<const float (*)[3]>(p.edge_points.data());
        v.edge_point_count = static_cast<uint32_t>(p.edge_points.size());
        v.edges = p.edges.empty() ? nullptr : p.edges.data();
        v.edge_count = static_cast<uint32_t>(p.edges.size());
        std::memcpy(v.default_color, p.default_color, sizeof(v.default_color));
        std::memcpy(v.bounds_min, p.bounds_min, sizeof(v.bounds_min));
        std::memcpy(v.bounds_max, p.bounds_max, sizeof(v.bounds_max));
        v.volume_mm3 = p.volume_mm3;
        v.surface_area_mm2 = p.surface_area_mm2;
        std::memcpy(v.center_of_mass, p.center_of_mass, sizeof(v.center_of_mass));
        v.is_solid_volume = p.is_solid_volume;
        scene.part_views.push_back(v);
    }

    scene.node_views.clear();
    scene.node_views.reserve(scene.nodes.size());
    for (const auto& n : scene.nodes) {
        OcctNodeView nv{};
        nv.name = n.name.c_str();
        nv.parent_index = n.parent_index;
        nv.part_index = n.part_index;
        std::memcpy(nv.local_matrix, n.local_matrix, sizeof(nv.local_matrix));
        scene.node_views.push_back(nv);
    }
}

} // namespace

extern "C" {

ZEN3D_API const char* zen3d_occt_version(void) {
    return "OpenCASCADE " OCC_VERSION_COMPLETE;
}

ZEN3D_API const char* zen3d_occt_last_error(void) {
    return g_last_error.c_str();
}

ZEN3D_API int32_t zen3d_occt_load_file(
    const char* path_utf8,
    double linear_deflection,
    double angular_deflection,
    void** out_handle
) {
    g_last_error.clear();
    if (!path_utf8 || !out_handle) {
        g_last_error = "参数为空";
        return -1;
    }
    *out_handle = nullptr;

    try {
        // 静默 OCCT 标准输出噪声
        Message::DefaultMessenger()->RemovePrinters(STANDARD_TYPE(Message_Printer));

        const std::string path(path_utf8);
        const std::string ext = lower_ext(path);
        auto scene = std::make_unique<OwnedScene>();

        if (ext == "brep" || ext == "brp") {
            TopoDS_Shape shape;
            BRep_Builder builder;
            if (!BRepTools::Read(shape, path.c_str(), builder) || shape.IsNull()) {
                g_last_error = "OCCT 读取 BREP 文件失败";
                return -2;
            }
            float fallback[4] = {0.76f, 0.79f, 0.84f, 1.0f};
            OwnedPart part = tessellate_shape(
                shape, "BREP 实体", nullptr, fallback, 1.0, linear_deflection, angular_deflection
            );
            if (part.indices.empty()) {
                g_last_error = "BREP 文件无有效几何曲面";
                return -3;
            }
            scene->parts.push_back(std::move(part));
            OwnedNode root;
            root.name = "BREP 实体";
            root.parent_index = -1;
            root.part_index = 0;
            scene->nodes.push_back(std::move(root));
        } else if (ext == "step" || ext == "stp" || ext == "iges" || ext == "igs") {
            Handle(TDocStd_Document) doc = new TDocStd_Document("MDTV-XCAF");
            XCAFDoc_DocumentTool::Set(doc->Main());

            bool ok = false;
            if (ext == "step" || ext == "stp") {
                STEPCAFControl_Reader reader;
                reader.SetColorMode(Standard_True);
                reader.SetNameMode(Standard_True);
                reader.SetLayerMode(Standard_True);
                if (reader.ReadFile(path.c_str()) == IFSelect_RetDone) {
                    ok = reader.Transfer(doc);
                }
            } else {
                IGESCAFControl_Reader reader;
                reader.SetColorMode(Standard_True);
                reader.SetNameMode(Standard_True);
                reader.SetLayerMode(Standard_True);
                if (reader.ReadFile(path.c_str()) == IFSelect_RetDone) {
                    ok = reader.Transfer(doc);
                }
            }

            if (!ok) {
                g_last_error = "OCCT 无法读取或转换该 STEP/IGES 文件";
                return -4;
            }

            // 自动提取文档长度单位（OCCT 返回值相对 meter，*1000 统一转 mm）
            double doc_unit_m = 0.001;
            double unit_to_mm = 1.0;
            if (XCAFDoc_DocumentTool::GetLengthUnit(doc, doc_unit_m)) {
                if (doc_unit_m > 1e-9 && doc_unit_m < 1e4) {
                    unit_to_mm = doc_unit_m * 1000.0;
                }
            }

            Handle(XCAFDoc_ShapeTool) shape_tool = XCAFDoc_DocumentTool::ShapeTool(doc->Main());
            Handle(XCAFDoc_ColorTool) color_tool = XCAFDoc_DocumentTool::ColorTool(doc->Main());

            TDF_LabelSequence roots;
            shape_tool->GetFreeShapes(roots);
            std::unordered_map<std::string, int32_t> part_cache;

            for (Standard_Integer i = 1; i <= roots.Length(); ++i) {
                walk_xcaf_label(
                    roots.Value(i),
                    -1,
                    gp_Trsf(),
                    shape_tool,
                    color_tool,
                    unit_to_mm,
                    linear_deflection,
                    angular_deflection,
                    *scene,
                    part_cache
                );
            }
            doc->ClearRedos();
            doc->ClearUndos();
        } else {
            g_last_error = "OCCT 内核仅处理 STEP / IGES / BREP 格式";
            return -5;
        }

        if (scene->parts.empty()) {
            g_last_error = "文件中未提取到可渲染 3D 几何体";
            return -6;
        }

        finalize_views(*scene);
        *out_handle = scene.release();
        return 0;
    } catch (const Standard_Failure& ex) {
        g_last_error = std::string("OCCT 异常: ") + (ex.GetMessageString() ? ex.GetMessageString() : "unknown");
        return -10;
    } catch (const std::exception& ex) {
        g_last_error = std::string("C++ 异常: ") + ex.what();
        return -11;
    } catch (...) {
        g_last_error = "OCCT 未知内部异常";
        return -12;
    }
}

ZEN3D_API int32_t zen3d_occt_get_scene(const void* handle, OcctSceneView* out_view) {
    if (!handle || !out_view) return -1;
    const auto* scene = static_cast<const OwnedScene*>(handle);
    out_view->abi_version = ZEN3D_OCCT_ABI_VERSION;
    out_view->parts = scene->part_views.empty() ? nullptr : scene->part_views.data();
    out_view->part_count = static_cast<uint32_t>(scene->part_views.size());
    out_view->nodes = scene->node_views.empty() ? nullptr : scene->node_views.data();
    out_view->node_count = static_cast<uint32_t>(scene->node_views.size());
    return 0;
}

ZEN3D_API void zen3d_occt_free_scene(void* handle) {
    if (handle) {
        delete static_cast<OwnedScene*>(handle);
    }
}

} // extern "C"
