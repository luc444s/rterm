use rterm::window_layout::{
    CSD_TITLEBAR_H, NORMAL_COLS, NORMAL_ROWS, grid_for_surface, initial_grid, surface_size,
};

#[test]
fn normal_window_ignores_cols_and_rows_and_starts_larger() {
    assert_eq!(initial_grid(true, 10, 5), (NORMAL_COLS, NORMAL_ROWS));
    assert_eq!(initial_grid(false, 80, 24), (80, 24));
}

#[test]
fn tiled_surface_size_maps_to_full_grid_inside_chrome() {
    // A tiled 840x525 logical surface with 7x15 cells and 28px CSD bar.
    let (cols, rows) = grid_for_surface(840, 525, 7, 15, CSD_TITLEBAR_H);
    assert_eq!(cols, 120);
    assert_eq!(rows, (525 - CSD_TITLEBAR_H) / 15);
    let (w, h) = surface_size(cols, rows, 7, 15, CSD_TITLEBAR_H);
    assert!(w <= 840 && h <= 525);
    assert!(840 - w < 7 && 525 - h < 15);
}

#[test]
fn partial_cells_are_floored_and_tiny_sizes_stay_at_least_one_cell() {
    assert_eq!(grid_for_surface(13, 29, 7, 15, 0), (1, 1));
    assert_eq!(grid_for_surface(1, 1, 0, 0, 0), (1, 1));
    assert_eq!(
        grid_for_surface(100, 10, 7, 15, CSD_TITLEBAR_H),
        (14, 1),
        "height smaller than the title bar still yields one row"
    );
}

#[test]
fn normal_window_uses_own_identity_not_launcher_roxi() {
    assert_eq!(rterm::window_layout::app_id(true), "rterm");
    assert_eq!(rterm::window_layout::title(true), "rterm");
    assert_eq!(rterm::window_layout::wm_class(true), b"rterm\0rterm\0");
    assert_eq!(rterm::window_layout::app_id(false), "roxi");
    assert_eq!(rterm::window_layout::title(false), "Roxi");
    assert_eq!(rterm::window_layout::wm_class(false), b"roxi\0roxi\0");
}
