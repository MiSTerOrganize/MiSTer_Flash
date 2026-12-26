derive_pll_clocks
derive_clock_uncertainty

# clk_sys and CLK_VIDEO come from one PLL at 1:2 and are timed together, as in
# the SNES core. There are no asynchronous crossings in the core itself.
