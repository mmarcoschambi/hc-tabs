use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::Term;
use alacritty_terminal::event::VoidListener;
use alacritty_terminal::term::Config;

#[test]
fn test_alacritty_cell_points_scrolled() {
    let size = TermSize::new(151, 34);
    let mut term = Term::new(Config::default(), &size, VoidListener);
    
    // Write 50 lines to populate scrollback
    use alacritty_terminal::vte::ansi::Processor;
    let mut processor: Processor = Processor::new();
    for i in 0..50 {
        let s = format!("Line {}\r\n", i);
        for byte in s.as_bytes() {
            processor.advance(&mut term, *byte);
        }
    }
    
    println!("Before scroll: display_offset = {}", term.renderable_content().display_offset);
    term.scroll_display(alacritty_terminal::grid::Scroll::Delta(10));
    let content = term.renderable_content();
    println!("After scroll: display_offset = {}", content.display_offset);
    
    let mut min_line = i32::MAX;
    let mut max_line = i32::MIN;
    let mut count = 0;
    
    for cell in content.display_iter {
        let line = cell.point.line.0;
        if line < min_line { min_line = line; }
        if line > max_line { max_line = line; }
        count += 1;
    }
    
    println!("Scrolled: cells count = {}, min_line = {}, max_line = {}", count, min_line, max_line);
}

#[test]
fn test_display_offset_on_pty_writes() {
    let size = TermSize::new(80, 24);
    let mut term = Term::new(Config::default(), &size, VoidListener);
    let mut processor: alacritty_terminal::vte::ansi::Processor = alacritty_terminal::vte::ansi::Processor::new();
    for i in 0..50 {
        let s = format!("Line {}\r\n", i);
        for byte in s.as_bytes() {
            processor.advance(&mut term, *byte);
        }
    }
    term.scroll_display(alacritty_terminal::grid::Scroll::Delta(10));
    assert_eq!(term.renderable_content().display_offset, 10);

    // Now write spinner updates at bottom:
    let spinner = "\r[spinner 1]\x1b[K";
    for byte in spinner.as_bytes() {
        processor.advance(&mut term, *byte);
    }
    assert_eq!(term.renderable_content().display_offset, 10);

    // Now write newline at bottom:
    let s = "Line 50\r\n";
    for byte in s.as_bytes() {
        processor.advance(&mut term, *byte);
    }
    // When a line scrolls off into history, display_offset increments to keep view anchored
    println!("After newline: display_offset = {}", term.renderable_content().display_offset);
    assert_eq!(term.renderable_content().display_offset, 11);
}
