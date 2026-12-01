//! A small safe wrapper over HiGHS's C API: a row-wise mixed-integer program, solved with the
//! options the backend's planner sets (`services/multi_stream_planner.py`), from a start solution.

use std::ffi::CString;
use std::os::raw::c_void;

use highs_sys as h;

pub const INF: f64 = f64::INFINITY;

/// A row-wise model under construction: bounds, and each row's coefficients.
#[derive(Default)]
pub struct Rows {
    pub col_lower: Vec<f64>,
    pub col_upper: Vec<f64>,
    pub row_lower: Vec<f64>,
    pub row_upper: Vec<f64>,
    pub starts: Vec<i32>,
    pub index: Vec<i32>,
    pub value: Vec<f64>,
}

impl Rows {
    pub fn col(&mut self, upper: f64) -> usize {
        self.col_lower.push(0.0);
        self.col_upper.push(upper);
        self.col_lower.len() - 1
    }

    pub fn row(&mut self, lower: f64, upper: f64, cols: &[usize], coefs: &[f64]) {
        assert_eq!(cols.len(), coefs.len(), "a row needs one coefficient per column");
        self.row_lower.push(lower);
        self.row_upper.push(upper);
        self.starts.push(i32::try_from(self.index.len()).expect("a model's nonzeros fit an int"));
        self.index.extend(cols.iter().map(|&c| i32::try_from(c).expect("a column index fits an int")));
        self.value.extend_from_slice(coefs);
    }

    pub fn num_col(&self) -> usize {
        self.col_lower.len()
    }

    /// Panics unless every buffer HiGHS reads has the length the model says (the fields are public,
    /// and HiGHS copies by those lengths before it checks anything), and every size fits its int.
    fn check(&self) {
        let (cols, rows, nnz) = (self.col_lower.len(), self.row_lower.len(), self.index.len());
        assert_eq!(self.col_upper.len(), cols, "column bounds differ in length");
        assert_eq!(self.row_upper.len(), rows, "row bounds differ in length");
        assert_eq!(self.starts.len(), rows, "one start per row");
        assert_eq!(self.value.len(), nnz, "one coefficient per index");
        assert!(cols <= i32::MAX as usize && rows <= i32::MAX as usize && nnz <= i32::MAX as usize);
        assert!(self.starts.windows(2).all(|w| w[0] <= w[1]), "row starts must not decrease");
        assert!(self.starts.iter().all(|&s| s >= 0 && s as usize <= nnz), "a row start past the end");
        assert!(self.index.iter().all(|&i| i >= 0 && (i as usize) < cols), "a column index out of range");
    }
}

pub struct Options {
    pub time_limit: f64,
    pub mip_rel_gap: f64,
    pub mip_abs_gap: f64,
}

pub struct Outcome {
    /// HiGHS found a feasible solution (the start counts).
    pub feasible: bool,
    /// HiGHS proved it optimal.
    pub optimal: bool,
    pub col_value: Vec<f64>,
}

/// Maximize `cost` over the model, `integer[c]` marking the integer columns, starting from `start`.
pub fn maximize(m: &Rows, cost: &[f64], integer: &[bool], start: &[f64], opts: &Options) -> Outcome {
    let num_col = m.num_col();
    let num_row = m.row_lower.len();
    assert_eq!(cost.len(), num_col);
    assert_eq!(integer.len(), num_col);
    assert_eq!(start.len(), num_col);
    m.check();
    let integrality: Vec<h::HighsInt> =
        integer.iter().map(|&i| if i { h::kHighsVarTypeInteger } else { h::kHighsVarTypeContinuous }).collect();
    unsafe {
        let highs = Highs::new();
        let p = highs.0;
        set_bool(p, "output_flag", false);
        set_int(p, "threads", 1); // one thread: the same input gives the same plan
        set_double(p, "time_limit", opts.time_limit);
        set_double(p, "mip_rel_gap", opts.mip_rel_gap);
        set_double(p, "mip_abs_gap", opts.mip_abs_gap);
        let status = h::Highs_passMip(
            p,
            num_col as h::HighsInt,
            num_row as h::HighsInt,
            m.index.len() as h::HighsInt,
            h::kHighsMatrixFormatRowwise,
            h::kHighsObjSenseMaximize,
            0.0,
            cost.as_ptr(),
            m.col_lower.as_ptr(),
            m.col_upper.as_ptr(),
            m.row_lower.as_ptr(),
            m.row_upper.as_ptr(),
            m.starts.as_ptr(),
            m.index.as_ptr(),
            m.value.as_ptr(),
            integrality.as_ptr(),
        );
        if status == h::kHighsStatusError {
            return Outcome { feasible: false, optimal: false, col_value: vec![] };
        }
        h::Highs_setSolution(p, start.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null());
        h::Highs_run(p);
        let model_status = h::Highs_getModelStatus(p);
        let mut primal: h::HighsInt = 0;
        let key = CString::new("primal_solution_status").unwrap();
        h::Highs_getIntInfoValue(p, key.as_ptr(), &mut primal);
        if primal != h::kHighsSolutionStatusFeasible {
            return Outcome { feasible: false, optimal: false, col_value: vec![] };
        }
        let mut col_value = vec![0.0; num_col];
        let mut col_dual = vec![0.0; num_col];
        let mut row_value = vec![0.0; num_row];
        let mut row_dual = vec![0.0; num_row];
        h::Highs_getSolution(
            p,
            col_value.as_mut_ptr(),
            col_dual.as_mut_ptr(),
            row_value.as_mut_ptr(),
            row_dual.as_mut_ptr(),
        );
        Outcome { feasible: true, optimal: model_status == h::kHighsModelStatusOptimal, col_value }
    }
}

struct Highs(*mut c_void);

impl Highs {
    unsafe fn new() -> Self {
        Highs(h::Highs_create())
    }
}

impl Drop for Highs {
    fn drop(&mut self) {
        unsafe { h::Highs_destroy(self.0) }
    }
}

unsafe fn set_bool(p: *mut c_void, name: &str, value: bool) {
    let key = CString::new(name).unwrap();
    h::Highs_setBoolOptionValue(p, key.as_ptr(), value as h::HighsInt);
}

unsafe fn set_int(p: *mut c_void, name: &str, value: h::HighsInt) {
    let key = CString::new(name).unwrap();
    h::Highs_setIntOptionValue(p, key.as_ptr(), value);
}

unsafe fn set_double(p: *mut c_void, name: &str, value: f64) {
    let key = CString::new(name).unwrap();
    h::Highs_setDoubleOptionValue(p, key.as_ptr(), value);
}

#[cfg(test)]
mod tests {
    use super::Rows;

    #[test]
    #[should_panic(expected = "a column index fits an int")]
    fn a_column_index_past_an_int_is_refused_not_wrapped() {
        let mut m = Rows::default();
        m.col(1.0);
        m.row(0.0, 1.0, &[i32::MAX as usize + 1], &[1.0]);
    }
}
