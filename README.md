<p align="center">
  <img src="assets/app_icon_512.png" alt="Zen3D Logo" width="72" height="72" />
</p>

<h1 align="center">Zen3D</h1>

<p align="center">
  <strong>极致轻量、秒开即用的离线 3D CAD 看图与审图器（STEP / IGES / STL / OBJ / 3MF / glTF）</strong>
</p>

<p align="center">
  完全本地离线 · 模型数据绝不上传 · 纯 Rust 原生 GPU 渲染 · 双核极简架构 · 零 VC++ 依赖
</p>

<p align="center">
  <img src="https://img.shields.io/badge/version-v0.1.0-2563eb?style=flat-square" alt="Version" height="20" />&nbsp;
  <img src="https://img.shields.io/badge/license-Apache--2.0-10b981?style=flat-square" alt="License" height="20" />&nbsp;
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20macOS-475569?style=flat-square" alt="Platform" height="20" />&nbsp;
  <img src="https://img.shields.io/badge/Lite-7.96%20MB%20(ZIP%203.71%20MB)-0f172a?style=flat-square" alt="Lite Size" height="20" />&nbsp;
  <img src="https://img.shields.io/badge/Full%20STEP%2FIGES-ZIP%209.29%20MB-0284c7?style=flat-square" alt="Full Size" height="20" />
</p>

## 界面预览

### 浅色高定主题（4×MSAA 拓扑棱边 + 交互 ViewCube + 实时包络与重量估算）
![Zen3D 浅色主题界面](assets/screenshots/preview_light.png)

### XYZ 动态剖切 + GPU 实心 45° 斜线截面封盖
![Zen3D 实心斜线剖切](assets/screenshots/preview_clip_cap.png)

### 深色主题 + 装配体一键爆炸视图
![Zen3D 深色爆炸视图](assets/screenshots/preview_dark_explode.png)

### 左右双视口分屏对比（支持同步视角联动）
![Zen3D 分屏对比](assets/screenshots/preview_split.png)

### 3D 叠合找不同（红删 / 绿增 / 灰未变差异热力图与偏差统计）
![Zen3D 3D叠合找不同](assets/screenshots/preview_diff.png)

### 工程白模（Clay）外观质感 + 连续多条 3D 测量标注
![Zen3D 工程白模与多条测量标注](assets/screenshots/preview_clay.png)

---

## 为什么做 Zen3D？

机械设计、钣金加工、外协采购和品质审图每天都要频繁打开客户的 `.step` / `.stp` / `.igs` / `.stl` / `.3mf` 3D 模型，但传统 3D 查看器（eDrawings / FreeCAD / 商业看图软件）动辄数百 MB 到 1 GB+、启动缓慢、附带弹窗或缺乏报价/核图必备的重量与孔径速查能力。

**Zen3D** 与 [ZenCAD (2D 看图器)](https://github.com/alaonx/ZenCAD) 一脉相承，采用**纯 Rust 前端 + 单后端 `wgpu`（DX12 / Metal）+ 可选独立极度裁剪 OCCT 动态内核**的双核架构：

| 形态 | 组成 | 实测体积（Windows x64） | 核心优势 |
| :--- | :--- | :---: | :--- |
| **Zen3D Lite（极速单文件版）** | 仅单个 `zen3d.exe`（零 DLL、静态 CRT） | **`7.96 MB`**（ZIP **`3.71 MB`**） | 极致轻盈，毫秒秒开 **STL / OBJ / PLY / 3MF / glTF / GLB** 与常规基础 **STEP** |
| **Zen3D Full（工业全能版）** | `zen3d.exe` + 单个零依赖 `zen3d_occt.dll` | **`20.82 MB`**（ZIP **`9.29 MB`**） | 开箱 **99.5%+ 工业级 STEP / IGES / BREP** 全兼容、完整装配树与真 B-Rep 精密测量（仅为 Mayo ZIP 1/4.7、F3D ZIP 1/7） |

---

## 核心功能

### 1. 工业级 3D 渲染、三款外观质感与实心剖切
- **Studio 三点棚拍 PBR + 暗色零件护航 + 三大外观质感预设**：告别“塑料玩具感”，4× MSAA 硬件抗锯齿，深色主题下自动为纯黑阳极氧化零件补充边缘 Fresnel 微轮廓高光；支持一键切换 **金属 PBR / 工程哑光 / 工程白模（Clay）** 质感与 **实体+边线 / 纯实体 / 线框 / 透视 X-Ray**；
- **XYZ 三轴动态剖切 + 实时实心斜线封盖**：纯 GPU Stencil 双 Pass 实心封盖，支持可逆点击/反点开关，拖动滑块 60 FPS 切开复杂装配体不空心穿帮；
- **一键坐标立起与单位校正**：底部状态栏一键切换 **Z-Up / Y→Z 立起** 与手动覆写 **`mm / cm / m / inch`** 单位，全链路实时同步渲染、测距、包络、体积重量与导出。

### 2. 装配树、右键直控、爆炸图与 3D 叠合找不同
- **装配结构树 & 3D 视口右键菜单**：支持关键字检索、显隐切换、**可逆点击/反点孤立**（自动记录并无损还原孤立前显隐快照）、单件透明度调节与聚焦；3D 视口内右键短按零件直接弹出菜单（隐藏 / 孤立或取消孤立 / 30% 半透明 / 聚焦 / 复制零件名）；
- **可逆一键爆炸图**：点击默认直接 **100% 径向炸开**，再次点击一键复位 0% 并收起面板，亦支持 0%–100% 滑块平滑调节；
- **多模型同台摆阵、分屏对比 & 3D 叠合找不同**：一次拖入多个 3D 文件自动整齐排开，按 `Ctrl+B` 开启左右双视口同步相机对比，或直接一键启动 **3D 叠合差异比对**（多线程 BVH 最近距离计算，红删 / 绿增 / 灰未变直观高亮改模位置并统计变更占比与最大偏差）。

### 3. 连续多条精准测量与 BOM 报价算重神器
- **点选直读孔径与连续多条 3D 测量标注**：点击圆柱面/圆孔边直接读取精确 **`Ø` 直径 / `R` 半径**；测量模式（`D`）支持智能捕捉顶点/边中点/圆心并 **连续叠加保留 `#1, #2...` 多条 3D 空间标注**，同时输出 **直线距离、`ΔX / ΔY / ΔZ`、平行面垂直间距、两孔圆心距与两面夹角**，支持单条/批量一键复制；
- **包络盒尺寸、材质重量估算与 BOM 表一键导出**：实时计算选中件或整机的 **`L × W × H`**、净体积与表面积，内置 9 种工业材质与自定义密度估算重量；一键导出 **装配体 BOM 汇总表（CSV / Excel）**，自动按唯一零件聚合数量 Qty、单件/小计重量与整机合计（内置 UTF-8 BOM 防 Excel 中文乱码）。

### 4. 一键格式转换与透明底高清出图
- **格式互转**：将当前可见模型（含 STEP/IGES 装配体）一键导出为 **Binary STL / OBJ(+MTL) / 3MF / GLB**；
- **透明底高清截图**：`Ctrl+Shift+C` 直接渲染 1080P 无背景透明图进剪贴板，贴进微信、PPT 与报价单秒出工业级效果图；同时支持 2K 透明底 PNG 文件导出。

---

## 常用快捷键

| 快捷键 | 功能说明 |
| :--- | :--- |
| `V` / `D` | 切换 **选择** / **精确测量** 模式 |
| `1` – `6` / `7` | 前 / 后 / 右 / 左 / 顶 / 底 标准六视图 / 等轴测视图 |
| `F` / `P` / `L` | 居中适应模型 / 切换透视与正交 / 显示或折叠装配树 |
| `Ctrl + B` | 开启或关闭左右双视口分屏对比 |
| `Ctrl + C` / `Ctrl + Shift + C` | 复制 1080P 高清视图 / 纯透明底高清图到剪贴板 |
| `Tab` / `F11` | 进入或退出无干扰极简模式（Zen Mode） |
| `Esc` | 清除测量、关闭弹窗或退出极简模式 |

---

## 从源码构建

```bash
# 1. 构建并运行纯 Rust 极速版 Zen3D（无需 C++ 依赖）
cargo test --workspace
cargo build --release -p cad3d-app

# 2. （可选）构建极度裁剪版 OCCT 工业动态内核（Windows）
./native/occt-kernel/build_windows.ps1
```

## 开源协议

- **主程序与全部 Rust Crates**：[Apache License 2.0](LICENSE)
- **独立 OCCT 工业内核动态库（`native/occt-kernel`）**：[LGPL-2.1 + Open CASCADE Exception](native/occt-kernel/LICENSE.LGPL-2.1)，由主程序在运行时通过操作系统原生接口动态加载隔离。
