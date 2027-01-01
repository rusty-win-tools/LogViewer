using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private sealed record LogRow(long Number, string Level, string Excerpt, bool Pending, bool Marked, int Start, int Length);
    private sealed record Inspection(long Number, string Level, long Offset, long Bytes, bool Clipped, bool Lossy, bool Pending, string Raw, string? Json);
    private sealed record Frame(long Generation, string Path, long Bytes, long Position, long Total, long Matches,
        long Clipped, bool Partial, long First, long Selected, bool Follow, bool Paused, bool Scanning, LogRow[] Rows,
        Inspection? Detail, string? Notice, int Bookmarks);
    private sealed record SavedLine(long Generation, string Path, LogRow Row, bool Current);
    private static readonly JsonSerializerOptions LogJson = new(JsonSerializerDefaults.Web);
    private readonly SemaphoreSlim logGate = new(1, 1);
    private readonly DispatcherTimer watch = new();
    private readonly TextBox filter = new() { PlaceholderText = "Filter lines (Ctrl+F)", MaxLength = 512, IsSpellCheckEnabled = false };
    private readonly CheckBox matchCase = new() { Content = "Match case", MinWidth = 0 };
    private readonly CheckBox regex = new() { Content = "Regex", MinWidth = 0 };
    private readonly ComboBox severity = new() { Width = 115 };
    private readonly TextBlock sourceName = Label("");
    private readonly TextBlock sourcePath = Caption("");
    private readonly TextBlock scanStatus = Caption("No file open");
    private readonly TextBlock matchCount = RustyUi.Cell("", numeric: true, muted: true);
    private readonly TextBlock scannedBytes = RustyUi.Cell("", numeric: true, muted: true);
    private readonly ProgressBar scanProgress = new() { Maximum = 1, Visibility = Visibility.Collapsed };
    private readonly TextBox lineNumber = new() { PlaceholderText = "Line #", Width = 104, MaxLength = 18 };
    private readonly TextBlock pageStatus = Caption("");
    private readonly ListView logRows = new();
    private readonly ContentControl logDetail = DetailHost();
    private readonly ContentControl noMatches = DetailHost();
    private readonly ListView savedRows = new();
    private readonly ContentControl savedDetail = DetailHost();
    private readonly TextBlock savedStatus = Caption("Bookmarks stay in memory for this session.");
    private readonly Button previous = IconButton("\uE76B", "Previous page");
    private readonly Button next = IconButton("\uE76C", "Next page");
    private readonly Button pause = new() { Content = "Pause" };
    private readonly Button follow = new() { Content = "Follow" };
    private readonly Grid logBody = new() { RowSpacing = 8 };
    private readonly ContentControl liveControls = new()
    {
        HorizontalContentAlignment = HorizontalAlignment.Stretch,
        VerticalContentAlignment = VerticalAlignment.Stretch
    };
    private readonly Border welcome = RustyUi.Empty("\uE8A5", "Follow a local log",
        "Drop one UTF-8 file here or press Ctrl+O. Filter lines as they arrive and keep snapshots with Ctrl+D. The source is read-only and bookmarks stay in memory until you close.");
    private Frame? frame;
    private SavedLine[] marks = [];
    private bool painting, retrying, pickingExport, opening, marking, preferJson;
    private int logPage;
    private bool watchingPage => logPage == 0;
    private int bookmarkCount;

    private static ContentControl DetailHost() => new()
    {
        HorizontalContentAlignment = HorizontalAlignment.Stretch, VerticalContentAlignment = VerticalAlignment.Stretch
    };

    private static Grid LineColumns(FrameworkElement number, FrameworkElement level, FrameworkElement message)
    {
        var row = RustyUi.Cells((number, 1), (level, .8), (message, 4.4));
        row.ColumnDefinitions[0].MinWidth = 68;
        row.ColumnDefinitions[0].MaxWidth = 104;
        row.ColumnDefinitions[1].MinWidth = 50;
        row.ColumnDefinitions[1].MaxWidth = 70;
        return row;
    }

    private Grid Split(ListView list, ContentControl detail, FrameworkElement empty)
    {
        list.ItemContainerStyle = StyleFor("ResultItem");
        var table = new Grid { RowSpacing = 3 };
        var header = RustyUi.Inset(LineColumns(RustyUi.Cell("Line", numeric: true, muted: true),
            RustyUi.Cell("Level", muted: true), RustyUi.Cell("Message", muted: true)));
        header.Padding = new(12, 6, 14, 6);
        Place(table, header);
        Place(table, list, true);
        var card = Card(detail);
        var split = RustyUi.Cells((table, 1.62), (card, 1));
        split.RowDefinitions.Add(new());
        split.RowDefinitions.Add(new());
        Grid.SetColumnSpan(empty, 2);
        split.Children.Add(empty);
        void Fit()
        {
            bool hasRows = list.Items.Count != 0;
            bool visible = showDetails && hasRows;
            bool stack = visible && split.ActualWidth < 755;
            empty.Visibility = ShowIf(!hasRows);
            table.Visibility = ShowIf(hasRows);
            card.Visibility = ShowIf(visible);
            Grid.SetColumnSpan(table, visible && !stack ? 1 : 2);
            Grid.SetColumnSpan(card, stack ? 2 : 1);
            Grid.SetColumn(card, stack ? 0 : 1);
            Grid.SetRow(card, stack ? 1 : 0);
            split.RowDefinitions[1].Height = stack ? new GridLength(.92, GridUnitType.Star) : new GridLength(0);
            split.RowSpacing = stack ? 12 : 0;
            split.MinHeight = !hasRows ? 125 : stack ? 510 : 205;
        }
        split.SizeChanged += (_, _) => Fit();
        detailPanels.Add(Fit);
        Fit();
        return split;
    }

    // Keep the virtualized list or text editor bounded; scroll the whole page only when the controls no longer fit.
    private static ScrollViewer FitSurface(Grid page, FrameworkElement workspace)
    {
        var scroll = new ScrollViewer { Content = page };
        var chrome = page.Children.OfType<FrameworkElement>().Where(child => child != workspace).ToArray();
        void Fit()
        {
            double fixedHeight = chrome.Sum(c => c.Visibility == Visibility.Visible ? c.ActualHeight : 0) + page.RowSpacing * chrome.Length;
            workspace.Height = Math.Max(workspace.MinHeight, Math.Floor(scroll.ActualHeight - fixedHeight));
        }
        workspace.Height = workspace.MinHeight;
        scroll.SizeChanged += (_, _) => Fit();
        workspace.RegisterPropertyChangedCallback(FrameworkElement.MinHeightProperty, (_, _) => Fit());
        foreach (var child in chrome) child.SizeChanged += (_, _) => Fit();
        return scroll;
    }

    private static void Place(Grid panel, FrameworkElement item, bool fill = false)
    {
        Grid.SetRow(item, panel.RowDefinitions.Count);
        panel.RowDefinitions.Add(fill ? new RowDefinition() : new RowDefinition { Height = GridLength.Auto });
        panel.Children.Add(item);
    }

    private void BuildPages()
    {
        ReceivePathsAsync = paths => OpenLogAsync(paths, paused: true);
        CanClosePreviewAsync = async () =>
        {
            if (exporting || pickingExport) { Notify("Finish or cancel the export before closing."); return false; }
            if (opening || marking) { Notify("Wait for the current operation to finish."); return false; }
            return bookmarkCount == 0 || await ConfirmAsync("Discard bookmarks?", "Session snapshots are not saved automatically. Export them first if you need to keep them.", "Discard");
        };
        AutomationProperties.SetName(filter, "Filter lines");
        AutomationProperties.SetName(severity, "Log level");
        AutomationProperties.SetName(lineNumber, "Original line number");
        AutomationProperties.SetName(logRows, "Matching log lines");
        AutomationProperties.SetName(savedRows, "Bookmarked lines");
        AutomationProperties.SetName(scanProgress, "Log indexing progress");
        pageStatus.TextWrapping = scanStatus.TextWrapping = savedStatus.TextWrapping = TextWrapping.Wrap;
        ToolTipService.SetToolTip(scanStatus, "Lines longer than 256 KiB are searched and displayed through that limit. Export preserves the original bytes.");
        sourcePath.IsTextSelectionEnabled = true;
        var open = ActionButton("Open log…", PickLogAsync, true);
        var refresh = ActionButton("Refresh", () => ReadFrameAsync(new { op = "refresh" }));
        var close = ActionButton("Close log", CloseLogAsync);
        close.KeyboardAccelerators.Add(new KeyboardAccelerator { Key = VirtualKey.W, Modifiers = VirtualKeyModifiers.Control });
        pause.Click += async (_, _) => await GuardAsync(() => ReadFrameAsync(new { op = "pause" }));
        follow.Click += async (_, _) => await GuardAsync(() => ReadFrameAsync(new { op = "follow", enabled = frame?.Follow != true }));
        var source = new StackPanel { Spacing = 2, Children = { sourceName, sourcePath } };
        var sourceActions = RustyUi.Toolbar(pause, follow, refresh, close);
        sourceActions.HorizontalAlignment = HorizontalAlignment.Right;
        var actions = RustyUi.Toolbar(matchCase, regex, severity, ActionButton("Apply", FilterAsync, true),
            ActionButton("Reset", ResetFilterAsync));
        actions.HorizontalAlignment = HorizontalAlignment.Right;
        var filters = RustyUi.Pair(filter, actions, 675, .55);
        filter.TextChanging += (_, _) => QueueFilter();
        severity.SelectionChanged += (_, _) => QueueFilter();
        regex.Click += (_, _) => QueueFilter();
        matchCase.Click += (_, _) => QueueFilter();
        filterDelay.Tick += async (_, _) => await GuardAsync(FilterAsync);
        filter.KeyDown += async (_, e) =>
        {
            if (e.Key != VirtualKey.Enter && e.Key != VirtualKey.Escape) return;
            e.Handled = true;
            await GuardAsync(async () =>
            {
                if (e.Key == VirtualKey.Escape) await ResetFilterAsync();
                else if (filterPending) await FilterAsync();
                else await MoveMatchAsync(1);
                if (watchingPage && !filterPending) logRows.Focus(FocusState.Keyboard);
            });
        };
        lineNumber.KeyDown += async (_, e) =>
        {
            if (e.Key == VirtualKey.Escape) { e.Handled = true; lineNumber.Text = ""; logRows.Focus(FocusState.Keyboard); return; }
            if (e.Key != VirtualKey.Enter) return;
            e.Handled = true;
            await GuardAsync(JumpAsync);
        };
        previous.Click += async (_, _) => await GuardAsync(() => ReadFrameAsync(new { op = "page", delta = -1 }));
        next.Click += async (_, _) => await GuardAsync(() => ReadFrameAsync(new { op = "page", delta = 1 }));
        var first = IconButton("\uE892", "First match (Home)");
        var last = IconButton("\uE893", "Last match and follow (End)");
        first.Click += async (_, _) => await GuardAsync(FirstMatchAsync);
        last.Click += async (_, _) => await GuardAsync(() => ReadFrameAsync(new { op = "follow" }));
        var jump = RustyUi.Toolbar(lineNumber, ActionButton("Go", JumpAsync));
        jump.HorizontalAlignment = HorizontalAlignment.Right;
        var pager = RustyUi.Pair(Row(RustyUi.Toolbar(first, previous, next, last), pageStatus, new Grid()), jump, 535, 1.8);
        pageStatus.VerticalAlignment = VerticalAlignment.Center;
        var lines = Split(logRows, logDetail, noMatches);
        var counts = RustyUi.Cells((matchCount, 1), (scannedBytes, 1.1));
        Place(logBody, RustyUi.Pair(source, sourceActions, 640, .68));
        Place(logBody, filters);
        Place(logBody, new StackPanel { Spacing = 5, Children = { RustyUi.Pair(scanStatus, counts, 600, .6), scanProgress } });
        Place(logBody, lines, true);
        Place(logBody, pager);
        Place(logBody, ExportBar(false));
        logRows.SelectionChanged += async (_, _) =>
        {
            if (painting || frame == null || logRows.SelectedIndex < 0) return;
            var move = new { op = "select", generation = frame.Generation, ordinal = frame.First + logRows.SelectedIndex };
            await GuardAsync(() => ReadFrameAsync(move));
        };
        EmptyLog();
        liveControls.Content = FitSurface(logBody, lines);
        AddPage("Log", "\uE8A5", new Grid { Children = { liveControls, welcome } }, async () =>
        {
            logPage = 0;
            if (severity.ItemsSource == null)
            {
                severity.ItemsSource = (await CallAsync(new { op = "levels" })).Deserialize<string[]>();
                severity.SelectedIndex = 0;
            }
            if (frame != null) await ReadFrameAsync(new { op = "view" });
        }, RustyUi.Toolbar(DetailsButton(), open));
        var saved = new Grid { RowSpacing = 12 };
        var snapshots = Split(savedRows, savedDetail, RustyUi.Empty("\uE8A4", "No bookmarks yet",
            "Select a line in Log and press Ctrl+D. A snapshot stays available even if the source is rotated or closed."));
        Place(saved, savedStatus);
        Place(saved, snapshots, true);
        Place(saved, ExportBar(true));
        savedRows.SelectionChanged += async (_, _) =>
        {
            if (!painting) await GuardAsync(ShowSavedAsync);
        };
        AddPage("Bookmarks", "\uE8A4", FitSurface(saved, snapshots), async () =>
        {
            logPage = 1;
            await LoadSavedAsync();
        }, DetailsButton());
        InstallLogCommands();
        watch.Tick += async (_, _) =>
        {
            watch.Stop();
            if (frame != null && logGate.CurrentCount > 0) await GuardAsync(() => ReadFrameAsync(new { op = "watch" }, polling: true));
        };
        exportTimer.Tick += async (_, _) => await GuardAsync(ExportProgressAsync);
    }

    private void EmptyLog()
    {
        frame = null;
        watch.Stop();
        liveControls.Visibility = Visibility.Collapsed;
        welcome.Visibility = Visibility.Visible;
        logRows.Items.Clear();
        sourceName.Text = sourcePath.Text = "";
        scanStatus.Text = "No file open";
        pageStatus.Text = "";
        scanProgress.Visibility = Visibility.Collapsed;
        logDetail.Content = null;
    }

    private async Task CloseLogAsync()
    {
        if (opening || marking || exporting || pickingExport) { Notify("Finish the operation before closing the source."); return; }
        if (!await CanClearLogFiltersAsync()) return;
        watch.Stop();
        await logGate.WaitAsync();
        try
        {
            await CallAsync(new { op = "close" });
            ClearFilters();
            EmptyLog();
        }
        finally { logGate.Release(); }
    }

    private async Task JumpAsync()
    {
        string target = lineNumber.Text;
        if (!long.TryParse(target, out long number) || number < 1) throw new ArgumentException("Enter a positive line number.");
        if (filterPending) await FilterAsync();
        if (filterPending || opening || !watchingPage || lineNumber.Text != target) return;
        await ReadFrameAsync(new { op = "line", number });
        if (watchingPage && lineNumber.Text == target)
        {
            lineNumber.Text = "";
            logRows.Focus(FocusState.Keyboard);
        }
    }

    private readonly DispatcherTimer filterDelay = new() { Interval = TimeSpan.FromMilliseconds(260) };
    private bool filterPending;
    private int filterRevision;

    private void QueueFilter()
    {
        if (painting || frame == null || opening) return;
        filterRevision++;
        filterPending = true;
        watch.Stop();
        filterDelay.Stop();
        filterDelay.Start();
        scanStatus.Text = "Filter changed. Showing previous matches until applied.";
    }

    private async Task FilterAsync()
    {
        filterDelay.Stop();
        if (frame == null || opening) return;
        int revision = ++filterRevision;
        filterPending = true;
        try
        {
            await ReadFrameAsync(new { op = "filter", text = filter.Text, @case = matchCase.IsChecked == true,
                regex = regex.IsChecked == true, severity = severity.SelectedIndex });
        }
        catch (PreviewException) when (revision != filterRevision) { return; }
        catch (PreviewException)
        {
            scanStatus.Text = "Filter not applied. Showing previous matches until you correct or reset the filter.";
            throw;
        }
        if (revision == filterRevision)
        {
            filterPending = false;
            ArmWatch();
        }
    }

    private void ClearFilters()
    {
        filterDelay.Stop();
        filterRevision++;
        filterPending = false;
        painting = true;
        try
        {
            matchCase.IsChecked = regex.IsChecked = false;
            filter.Text = lineNumber.Text = "";
            severity.SelectedIndex = 0;
        }
        finally { painting = false; }
    }

    private Task ResetFilterAsync() { ClearFilters(); return FilterAsync(); }

    private void ArmWatch()
    {
        watch.Stop();
        if (frame == null || pickingExport || opening || filterPending || (frame.Paused && !frame.Scanning)) return;
        watch.Interval = TimeSpan.FromMilliseconds(retrying ? 1600 : frame.Scanning ? 70 : 650);
        watch.Start();
    }

    private async Task ReadFrameAsync(object request, bool reset = false, bool polling = false)
    {
        watch.Stop();
        await logGate.WaitAsync();
        try
        {
            var response = await CallAsync(request);
            if (response.TryGetProperty("same", out _)) return;
            var state = response.Deserialize<Frame>(LogJson) ?? throw new InvalidDataException("No log frame was returned.");
            if (reset) ClearFilters();
            retrying = false;
            bookmarkCount = state.Bookmarks;
            bool changedSource = frame?.Generation != state.Generation;
            PaintLog(state);
            frame = state;
            if (changedSource && logPage == 1 && !opening) await ShowSavedAsync();
        }
        catch (PreviewException error) when (polling)
        {
            retrying = true;
            scanStatus.Text = error.Message;
            if (error.Disconnected) EmptyLog();
        }
        finally { logGate.Release(); ArmWatch(); }
    }

    private static Grid LineItem(LogRow row, string? path = null)
    {
        var number = RustyUi.Cell($"{(row.Marked ? "★ " : "")}{row.Number:N0}{(row.Pending ? "…" : "")}", numeric: true, muted: !row.Marked);
        var level = RustyUi.Cell(row.Level, muted: row.Level is "Trace" or "Debug" or "Other");
        if (row.Level is "Warn" or "Error" or "Fatal") level.FontWeight = Microsoft.UI.Text.FontWeights.SemiBold;
        var text = new TextBlock
        {
            FontFamily = new FontFamily("Cascadia Mono, Consolas"), FontSize = 13,
            TextTrimming = TextTrimming.CharacterEllipsis, VerticalAlignment = VerticalAlignment.Center
        };
        if (row.Length > 0)
        {
            text.Inlines.Add(new Run { Text = row.Excerpt[..row.Start] });
            text.Inlines.Add(new Run { Text = row.Excerpt.Substring(row.Start, row.Length), FontWeight = Microsoft.UI.Text.FontWeights.Bold, TextDecorations = Windows.UI.Text.TextDecorations.Underline });
            text.Inlines.Add(new Run { Text = row.Excerpt[(row.Start + row.Length)..] });
        }
        else text.Text = row.Excerpt.Length == 0 ? "(empty line)" : row.Excerpt;
        ToolTipService.SetToolTip(text, row.Excerpt);
        FrameworkElement message = path == null ? text :
            new StackPanel { Spacing = 2, Children = { text, RustyUi.Cell(path, muted: true) } };
        var item = LineColumns(number, level, message);
        string description = $"Line {row.Number}, {row.Level}{(row.Pending ? ", partial" : "")}{(row.Marked ? ", bookmarked" : "")}: {row.Excerpt}";
        AutomationProperties.SetName(item, path == null ? description : $"{description}. {path}");
        return item;
    }

    private void PaintLog(Frame state)
    {
        liveControls.Visibility = Visibility.Visible;
        welcome.Visibility = Visibility.Collapsed;
        if (frame?.Path != state.Path)
        {
            sourceName.Text = Path.GetFileName(state.Path);
            sourcePath.Text = state.Path;
            ToolTipService.SetToolTip(sourceName, state.Path);
            ToolTipService.SetToolTip(sourcePath, state.Path);
        }
        pause.Content = state.Paused ? "Resume" : "Pause";
        follow.Content = state.Follow ? "Stop following" : "Follow";
        scanStatus.Text = (state.Scanning ? "Indexing" : state.Paused ? "Paused" : state.Follow ? "Following" : "Live") +
            (state.Partial ? "  ·  Last line partial" : "") +
            (state.Clipped > 0 ? $"  ·  {state.Clipped:N0} clipped" : "");
        matchCount.Text = $"{state.Matches:N0} matches / {state.Total:N0} lines";
        scannedBytes.Text = $"{state.Position:N0} / {state.Bytes:N0} bytes";
        scanProgress.Visibility = ShowIf(state.Scanning);
        scanProgress.Value = (double)state.Position / Math.Max(1, state.Bytes);
        previous.IsEnabled = state.First > 0;
        next.IsEnabled = state.First + state.Rows.Length < state.Matches;
        pageStatus.Text = state.Matches == 0 ? "" : $"Matches {state.First + 1:N0}–{state.First + state.Rows.Length:N0} of {state.Matches:N0}";
        painting = true;
        try
        {
            if (frame?.Generation != state.Generation || frame.First != state.First) logRows.Items.Clear();
            while (logRows.Items.Count > state.Rows.Length) logRows.Items.RemoveAt(logRows.Items.Count - 1);
            for (int i = 0; i < state.Rows.Length; i++)
            {
                if (i == logRows.Items.Count) logRows.Items.Add(LineItem(state.Rows[i]));
                else if (frame?.Rows[i] != state.Rows[i]) logRows.Items[i] = LineItem(state.Rows[i]);
            }
            if (frame == null || (frame.Rows.Length == 0) != (state.Rows.Length == 0)) RefreshDetailLayout();
            if (state.Rows.Length > 0 && (logRows.SelectedIndex != state.Selected - state.First || state.Follow))
            {
                logRows.SelectedIndex = (int)(state.Selected - state.First);
                logRows.ScrollIntoView(logRows.SelectedItem);
            }
        }
        finally { painting = false; }
        if (state.Detail is Inspection line)
        {
            bool marked = state.Rows[(int)(state.Selected - state.First)].Marked;
            if (frame?.Generation != state.Generation || frame.Detail != line ||
                frame.Rows[(int)(frame.Selected - frame.First)].Marked != marked)
            {
                var toggle = ActionButton(marked ? "Unbookmark" : "Bookmark", ToggleBookmarkAsync);
                logDetail.Content = InspectionPane(line, toggle);
            }
        }
        else
        {
            logDetail.Content = null;
            if (frame == null || frame.Detail != null || frame.Scanning != state.Scanning ||
                (frame.Total == 0) != (state.Total == 0) || frame.Paused != state.Paused)
                noMatches.Content = state.Scanning ? RustyUi.Empty("\uE721", "Indexing the log", "Matching lines will appear as the file is read.")
                    : state.Total == 0 ? RustyUi.Empty("\uE8A5", "No lines yet", state.Paused ? "Resume to follow new writes." : "Waiting for the first line.")
                    : RustyUi.Empty("\uE721", "No matching lines", "Change the search or level, or select Reset to show every line.");
        }
        if (state.Notice != null) Notify(state.Notice);
    }

    private ScrollViewer InspectionPane(Inspection line, Button action, Button? reveal = null)
    {
        var pane = new Grid { RowSpacing = 8 };
        var heading = Heading($"Line {line.Number:N0}" + (line.Pending ? "  ·  Partial" : ""));
        heading.TextWrapping = TextWrapping.Wrap;
        Place(pane, RustyUi.Toolbar(heading, RustyUi.Badge(line.Level)));
        Place(pane, RustyUi.Cells((RustyUi.Cell($"Offset {line.Offset:N0}", muted: true), 1.3),
            (RustyUi.Cell($"{line.Bytes:N0} bytes", numeric: true, muted: true), 1)));
        if (line.Clipped || line.Lossy)
            Place(pane, new TextBlock { TextWrapping = TextWrapping.Wrap, Text = "Displayed text is incomplete. Export this line to keep all original bytes." });
        var json = new CheckBox { Content = "JSON", IsChecked = preferJson };
        AutomationProperties.SetName(json, "Show formatted JSON");
        var viewer = new TextBox { TextWrapping = TextWrapping.Wrap, AcceptsReturn = true, IsReadOnly = true,
            IsSpellCheckEnabled = false, FontFamily = new FontFamily("Cascadia Mono, Consolas"), MinHeight = 115,
            PlaceholderText = "This line is empty." };
        AutomationProperties.SetName(viewer, "Selected line");
        string Displayed() => json.IsChecked == true && line.Json != null ? line.Json : line.Raw;
        var controls = new Grid();
        void Render() => ShowDetailPage(Displayed(), viewer, controls);
        json.Click += (_, _) => { preferJson = json.IsChecked == true; Render(); };
        Render();
        if (line.Json is string formatted)
            Place(pane, RustyUi.Toolbar(json, ActionButton("Copy JSON", () => CopyLineAsync(line, formatted))));
        Place(pane, viewer, true);
        Place(pane, controls);
        var copy = ActionButton("Copy raw", () => CopyLineAsync(line, line.Raw));
        Place(pane, reveal == null ? RustyUi.Toolbar(copy, action) : RustyUi.Toolbar(copy, reveal, action));
        return FitSurface(pane, viewer);
    }

    private async Task LoadSavedAsync()
    {
        int index = Math.Max(0, savedRows.SelectedIndex);
        marks = (await CallAsync(new { op = "bookmarks" })).Deserialize<SavedLine[]>(LogJson) ?? [];
        if (lastBookmark is { } latest)
        {
            int added = Array.FindIndex(marks, mark => (mark.Generation, mark.Row.Number) == latest);
            if (added >= 0) index = added;
            lastBookmark = null;
        }
        bookmarkCount = marks.Length;
        savedStatus.Text = $"{marks.Length:N0} of 500 snapshots  ·  16 MiB limit  ·  In memory until you close";
        painting = true;
        try
        {
            savedRows.Items.Clear();
            foreach (var mark in marks) savedRows.Items.Add(LineItem(mark.Row, mark.Path));
            RefreshDetailLayout();
            savedRows.SelectedIndex = Math.Min(index, marks.Length - 1);
            if (savedRows.SelectedItem != null) savedRows.ScrollIntoView(savedRows.SelectedItem);
        }
        finally { painting = false; }
        UpdateExportLayout();
        await ShowSavedAsync();
    }

    private async Task ShowSavedAsync()
    {
        int index = savedRows.SelectedIndex;
        savedInspection = null;
        if (index < 0 || index >= marks.Length)
        {
            savedDetail.Content = null;
            return;
        }
        var saved = marks[index];
        long generation = saved.Generation, number = saved.Row.Number;
        savedDetail.Content = Caption("Reading snapshot…");
        var response = await CallAsync(new { op = "saved", generation, number });
        if (savedRows.SelectedIndex != index || index >= marks.Length || marks[index] != saved ||
            response.Deserialize<Inspection>(LogJson) is not Inspection detail) return;
        savedInspection = detail;
        Button? reveal = null;
        if (frame?.Generation == generation) reveal = ActionButton("Show in log", async () =>
        {
            if (!await CanClearLogFiltersAsync()) return;
            await ReadFrameAsync(new { op = "reveal", generation, number }, reset: true);
            GoTo(0);
        });
        savedDetail.Content = InspectionPane(detail, ActionButton("Remove", ToggleBookmarkAsync), reveal);
    }

    partial void OnPreviewClosed()
    {
        watch.Stop();
        filterDelay.Stop();
        exportTimer.Stop();
    }
}
