use super::*;

#[derive(Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Face {
    /// BIM 构件 ID，1 至 96 位 ASCII 字母、数字或 _ . : $ -
    component_id: String,
    /// wall、floor 或 other
    kind: String,
    /// 设计面中心 XYZ，米
    center_m: [f64; 3],
    /// 正方向，指向被测空间。楼板向上
    normal: [f64; 3],
    /// 与法线正交的面内宽度方向
    axis_u: [f64; 3],
    /// 沿 U 和 normal × U 的宽高，米
    size_m: [f64; 2],
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    pub faces: Vec<Face>,
}
#[derive(Clone, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Inspection {
    /// 有向矩形设计面，与 bim_file_id 二选一
    pub faces: Vec<Face>,
    /// 参考采样点支持半径，默认 0.10 米
    support_m: f64,
    /// 点到设计面最大分析距离，默认 1 米
    reach_m: f64,
    /// 面积积分网格，默认 0.05 米
    cell_m: f64,
    /// 合格点绝对偏差上限，默认 10 毫米
    tolerance_mm: f64,
    /// 平整度峰谷差筛查上限，默认 8 毫米
    flatness_mm: f64,
    /// 墙面垂直度上限，默认 5 毫米每米
    verticality_mm_per_m: f64,
    /// 参与拟合的最大绝对偏差，默认 30 毫米
    fit_band_mm: f64,
    /// 障碍物候选最小正向平均高度，默认 150 毫米
    obstacle_mm: f64,
    /// 两面距离差不超过此值时不关联，默认 1 毫米
    ambiguity_mm: f64,
    /// 聚类方向，both、positive 或 negative
    direction: String,
}
impl Default for Inspection {
    fn default() -> Self {
        Self {
            faces: vec![],
            support_m: 0.1,
            reach_m: 1.,
            cell_m: 0.05,
            tolerance_mm: 10.,
            flatness_mm: 8.,
            verticality_mm_per_m: 5.,
            fit_band_mm: 30.,
            obstacle_mm: 150.,
            ambiguity_mm: 1.,
            direction: "both".into(),
        }
    }
}
impl Inspection {
    pub fn append(&self, faces: &[Face], line: &mut String) -> Result<()> {
        let sign = match self.direction.as_str() {
            "both" => 0,
            "positive" => 1,
            "negative" => -1,
            _ => return Err(INVALID),
        };
        if !(1..=256).contains(&faces.len())
            || !(0.001..=2.).contains(&self.support_m)
            || !(0.001..=10.).contains(&self.reach_m)
            || !(0.001..=1.).contains(&self.cell_m)
            || !(0.0..=100.).contains(&self.ambiguity_mm)
            || [
                self.tolerance_mm,
                self.flatness_mm,
                self.verticality_mm_per_m,
                self.fit_band_mm,
                self.obstacle_mm,
            ]
            .iter()
            .any(|v| !(0.001..=10000.).contains(v))
            || self.fit_band_mm < self.tolerance_mm
            || self.obstacle_mm <= self.tolerance_mm
        {
            return Err(INVALID);
        }
        line.push_str(&format!(
            " V2 {} {} {} {} {} {} {} {} {} {sign} {}",
            self.support_m,
            self.reach_m,
            self.cell_m,
            self.tolerance_mm,
            self.flatness_mm,
            self.verticality_mm_per_m,
            self.fit_band_mm,
            self.obstacle_mm,
            self.ambiguity_mm,
            faces.len()
        ));
        for f in faces {
            if !(1..=96).contains(&f.component_id.len())
                || !f
                    .component_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.:$-".contains(&b))
                || !matches!(f.kind.as_str(), "wall" | "floor" | "other")
                || f.size_m.iter().any(|v| !(0.001..=10000.).contains(v))
            {
                return Err(INVALID);
            }
            line.push_str(&format!(" {} {}", f.component_id, f.kind));
            for v in f
                .center_m
                .into_iter()
                .chain(f.normal)
                .chain(f.axis_u)
                .chain(f.size_m)
            {
                if v.abs() > 100000. {
                    return Err(INVALID);
                }
                line.push_str(&format!(" {v}"));
            }
        }
        Ok(())
    }
}
