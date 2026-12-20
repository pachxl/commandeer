param(
    [string[]]$Trace = @(),
    [string[]]$Metadata = @(),
    [string]$OutputDirectory = '',
    [ValidateRange(1, 1000)][double]$RefreshHz = 60,
    [switch]$Quiet
)

# Reads one or two palette perf traces (nanos,mark,a,b) plus optional trial
# metadata (trials.json from windows-latency.ps1, or bare trace CSVs), computes
# latency percentiles and work counts, and writes latency-report.json and
# latency-report.md. See the Markdown preamble for pairing definitions and the
# limits of each metric.

$ErrorActionPreference = 'Stop'

function Get-PropertyValue($Object, [string]$Name, $Default = $null) {
    if ($null -eq $Object) { return $Default }
    if ($Object -is [System.Collections.IDictionary]) {
        if ($Object.Contains($Name)) { return $Object[$Name] }
        return $Default
    }
    $property = $Object.PSObject.Properties[$Name]
    if ($null -ne $property) { return $property.Value }
    return $Default
}

function Write-Utf8([string]$Path, [string]$Content) {
    $directory = Split-Path -Parent $Path
    if ($directory -and -not (Test-Path -LiteralPath $directory)) {
        New-Item -ItemType Directory -Path $directory -Force | Out-Null
    }
    $utf8 = New-Object Text.UTF8Encoding $false
    [IO.File]::WriteAllText($Path, $Content, $utf8)
}

function Write-JsonFile([string]$Path, $Value) {
    Write-Utf8 $Path (ConvertTo-Json -InputObject $Value -Depth 16)
}

function Format-Culture([double]$Value, [string]$Format = '0.###') {
    return [string]::Format([Globalization.CultureInfo]::InvariantCulture, $Format, $Value)
}

function Format-NullableNumber($Value) {
    if ($null -eq $Value) { return 'n/a' }
    return Format-Culture ([double]$Value) '0.###'
}

function Convert-NanosToMs([double]$Nanos, [int]$Decimals = 3) {
    return [Math]::Round($Nanos / 1000000.0, $Decimals)
}

function Get-NearestRankValue([long[]]$Sorted, [double]$Percentile) {
    $count = $Sorted.Length
    if ($count -eq 0) { return $null }
    $rank = [int][Math]::Ceiling(($Percentile / 100.0) * $count)
    if ($rank -lt 1) { $rank = 1 }
    if ($rank -gt $count) { $rank = $count }
    return $Sorted[$rank - 1]
}

function New-MetricSummary($Nanoseconds) {
    if ($null -eq $Nanoseconds) {
        return [ordered]@{ Count = 0; P50Ms = $null; P95Ms = $null; P99Ms = $null; MaxMs = $null }
    }
    $array = @($Nanoseconds | ForEach-Object { [long]$_ })
    $count = $array.Count
    if ($count -eq 0) {
        return [ordered]@{ Count = 0; P50Ms = $null; P95Ms = $null; P99Ms = $null; MaxMs = $null }
    }
    $sorted = New-Object long[] $count
    for ($index = 0; $index -lt $count; $index++) { $sorted[$index] = $array[$index] }
    [Array]::Sort($sorted)
    $p50 = Get-NearestRankValue $sorted 50
    $p95 = Get-NearestRankValue $sorted 95
    $p99 = Get-NearestRankValue $sorted 99
    $max = $sorted[$count - 1]
    return [ordered]@{
        Count = $count
        P50Ms = Convert-NanosToMs $p50
        P95Ms = Convert-NanosToMs $p95
        P99Ms = Convert-NanosToMs $p99
        MaxMs  = Convert-NanosToMs $max
    }
}

function Read-TraceFile([string]$Path) {
    $events = New-Object System.Collections.Generic.List[object]
    $malformed = 0
    $dropped = 0
    $totalLines = 0
    if (Test-Path -LiteralPath $Path -PathType Leaf) {
        $reader = New-Object IO.StreamReader($Path, [Text.Encoding]::UTF8)
        try {
            while ($null -ne ($line = $reader.ReadLine())) {
                if ([string]::IsNullOrWhiteSpace($line)) { continue }
                $totalLines++
                $parts = $line.Split(',')
                if ($parts.Count -lt 4) { $malformed++; continue }
                $nanos = [long]0
                $a = [long]0
                $b = [long]0
                if (-not [long]::TryParse($parts[0].Trim(), [ref]$nanos)) { $malformed++; continue }
                if (-not [long]::TryParse($parts[2].Trim(), [ref]$a)) { $malformed++; continue }
                if (-not [long]::TryParse($parts[3].Trim(), [ref]$b)) { $malformed++; continue }
                $mark = $parts[1].Trim()
                if ([string]::IsNullOrEmpty($mark)) { $malformed++; continue }
                if ($mark -eq 'Dropped') {
                    if ($a -gt 0) { $dropped += [int]$a }
                    continue
                }
                $events.Add([pscustomobject]@{ Nanos = $nanos; Mark = $mark; A = $a; B = $b })
            }
        } finally {
            $reader.Dispose()
        }
    }
    return [pscustomobject]@{
        Events = $events.ToArray()
        EventCount = $events.Count
        MalformedLines = $malformed
        DroppedEvents = $dropped
        TotalLines = $totalLines
    }
}

function Get-IncrementedCount($Counts, [string]$Mark) {
    if ($Counts.ContainsKey($Mark)) { $Counts[$Mark] = [int]$Counts[$Mark] + 1 } else { $Counts[$Mark] = 1 }
}

function Get-Count($Counts, [string]$Mark) {
    if ($Counts.ContainsKey($Mark)) { return [int]$Counts[$Mark] }
    return 0
}

function Analyze-Trace([string]$TracePath, $MetadataRecord, [double]$ReportRefreshHz) {
    $trace = Read-TraceFile $TracePath
    $events = @($trace.Events)
    $counts = @{}
    $queryToRender = New-Object System.Collections.Generic.List[long]
    $queryToFrame = New-Object System.Collections.Generic.List[long]
    $keyToRender = New-Object System.Collections.Generic.List[long]
    $rankDurations = New-Object System.Collections.Generic.List[long]
    $renderDurations = New-Object System.Collections.Generic.List[long]
    $showToFrame = New-Object System.Collections.Generic.List[long]

    $coalescedQueries = 0
    $unmatchedQueries = 0
    $coalescedKeys = 0
    $unmatchedKeys = 0
    $unmatchedShows = 0
    $unmatchedRenderStarts = 0
    $unmatchedRenderEnds = 0
    $unmatchedRankStarts = 0
    $unmatchedRankEnds = 0
    $unpairedRendersForFrame = 0
    $queriesMissingFrame = 0
    $unmatchedFrames = 0
    $sameSizeWrites = 0
    $previousWriteWidth = $null
    $previousWriteHeight = $null

    $pendingQuery = $null
    $pendingKey = $null
    $pendingRenderStart = $null
    $pendingRankStart = $null
    $pendingShow = $null
    $frameQueue = New-Object 'System.Collections.Generic.Queue[object]'

    $sessions = New-Object System.Collections.Generic.List[object]
    $currentSession = $null
    $lastNanos = [long]0

    foreach ($event in $events) {
        $nanos = [long]$event.Nanos
        $mark = [string]$event.Mark
        $a = [long]$event.A
        $b = [long]$event.B
        $lastNanos = $nanos
        Get-IncrementedCount $counts $mark

        switch ($mark) {
            'QueryInput' {
                if ($null -ne $pendingQuery) { $coalescedQueries++ }
                $pendingQuery = $nanos
            }
            'KeyInput' {
                if ($null -ne $pendingKey) { $coalescedKeys++ }
                $pendingKey = $nanos
            }
            'RenderStart' {
                if ($null -ne $pendingRenderStart) { $unmatchedRenderStarts++ }
                $pendingRenderStart = $nanos
            }
            'RenderEnd' {
                $pairedQueryNanos = $null
                if ($null -ne $pendingQuery) {
                    $queryToRender.Add($nanos - [long]$pendingQuery)
                    $pairedQueryNanos = $pendingQuery
                    $pendingQuery = $null
                }
                if ($null -ne $pendingKey) {
                    $keyToRender.Add($nanos - [long]$pendingKey)
                    $pendingKey = $null
                }
                if ($null -eq $pendingRenderStart) {
                    $unmatchedRenderEnds++
                } else {
                    $renderDurations.Add($nanos - [long]$pendingRenderStart)
                    $pendingRenderStart = $null
                }
                $frameQueue.Enqueue([pscustomobject]@{ Nanos = $nanos; QueryNanos = $pairedQueryNanos })
            }
            'RankStart' {
                if ($null -ne $pendingRankStart) { $unmatchedRankStarts++ }
                $pendingRankStart = $nanos
            }
            'RankEnd' {
                if ($null -eq $pendingRankStart) {
                    $unmatchedRankEnds++
                } else {
                    $rankDurations.Add($nanos - [long]$pendingRankStart)
                    $pendingRankStart = $null
                }
            }
            'ResizeWrite' {
                if ($null -ne $previousWriteWidth -and $previousWriteWidth -eq $a -and $previousWriteHeight -eq $b) {
                    $sameSizeWrites++
                }
                $previousWriteWidth = $a
                $previousWriteHeight = $b
            }
            'Show' {
                if ($null -ne $pendingShow) { $unmatchedShows++ }
                $pendingShow = $nanos
                if ($null -ne $currentSession) {
                    $sessions.Add([pscustomobject]@{
                        ShowNanos = $currentSession.ShowNanos
                        HideNanos = $nanos
                        Frames = $currentSession.Frames
                    })
                }
                $currentSession = [pscustomobject]@{
                    ShowNanos = $nanos
                    HideNanos = $null
                    Frames = New-Object System.Collections.Generic.List[long]
                }
            }
            'Frame' {
                if ($null -ne $currentSession) { $currentSession.Frames.Add($nanos) }
                if ($null -ne $pendingShow) {
                    $showToFrame.Add($nanos - [long]$pendingShow)
                    $pendingShow = $null
                }
                if ($frameQueue.Count -gt 0) {
                    $queued = $frameQueue.Dequeue()
                    if ($null -ne $queued.QueryNanos) {
                        $queryToFrame.Add($nanos - [long]$queued.QueryNanos)
                    }
                } else {
                    $unmatchedFrames++
                }
            }
            'Hide' {
                if ($null -ne $pendingShow) { $unmatchedShows++; $pendingShow = $null }
                if ($null -ne $pendingQuery) { $unmatchedQueries++; $pendingQuery = $null }
                if ($null -ne $pendingKey) { $unmatchedKeys++; $pendingKey = $null }
                if ($null -ne $pendingRenderStart) { $unmatchedRenderStarts++; $pendingRenderStart = $null }
                if ($null -ne $pendingRankStart) { $unmatchedRankStarts++; $pendingRankStart = $null }
                while ($frameQueue.Count -gt 0) {
                    $queued = $frameQueue.Dequeue()
                    $unpairedRendersForFrame++
                    if ($null -ne $queued.QueryNanos) { $queriesMissingFrame++ }
                }
                if ($null -ne $currentSession) {
                    $sessions.Add([pscustomobject]@{
                        ShowNanos = $currentSession.ShowNanos
                        HideNanos = $nanos
                        Frames = $currentSession.Frames
                    })
                    $currentSession = $null
                }
            }
        }
    }

    if ($null -ne $pendingShow) { $unmatchedShows++ }
    if ($null -ne $pendingQuery) { $unmatchedQueries++ }
    if ($null -ne $pendingKey) { $unmatchedKeys++ }
    if ($null -ne $pendingRenderStart) { $unmatchedRenderStarts++ }
    if ($null -ne $pendingRankStart) { $unmatchedRankStarts++ }
    while ($frameQueue.Count -gt 0) {
        $queued = $frameQueue.Dequeue()
        $unpairedRendersForFrame++
        if ($null -ne $queued.QueryNanos) { $queriesMissingFrame++ }
    }
    if ($null -ne $currentSession) {
        $sessions.Add([pscustomobject]@{
            ShowNanos = $currentSession.ShowNanos
            HideNanos = $lastNanos
            Frames = $currentSession.Frames
        })
        $currentSession = $null
    }

    $gaps = New-Object System.Collections.Generic.List[long]
    $gapRecords = New-Object System.Collections.Generic.List[object]
    foreach ($session in $sessions) {
        $distinct = New-Object System.Collections.Generic.List[long]
        $previousFrame = $null
        foreach ($frameNanos in $session.Frames) {
            if ($null -eq $previousFrame -or $previousFrame -ne $frameNanos) {
                $distinct.Add([long]$frameNanos)
                $previousFrame = $frameNanos
            }
        }
        for ($index = 1; $index -lt $distinct.Count; $index++) {
            $gap = $distinct[$index] - $distinct[$index - 1]
            $gaps.Add($gap)
            $gapRecords.Add([pscustomobject]@{ GapNanos = $gap; AfterNanos = $distinct[$index - 1] })
        }
    }
    $gapMetric = New-MetricSummary $gaps
    $longThresholdMs = 2000.0 / $ReportRefreshHz
    $longThresholdNanos = [double]($longThresholdMs * 1000000.0)
    $longGaps = 0
    foreach ($gap in $gaps) {
        if ([double]$gap -gt $longThresholdNanos) { $longGaps++ }
    }
    $topGaps = New-Object System.Collections.Generic.List[object]
    $sortedRecords = @($gapRecords | Sort-Object GapNanos -Descending | Select-Object -First 5)
    foreach ($record in $sortedRecords) {
        $topGaps.Add([ordered]@{
            GapMs   = Convert-NanosToMs $record.GapNanos
            AfterMs = Convert-NanosToMs $record.AfterNanos
        })
    }

    $queries = Get-Count $counts 'QueryInput'
    $keys = Get-Count $counts 'KeyInput'
    $interactions = $queries + $keys
    $workCounts = [ordered]@{
        Ranks          = Get-Count $counts 'RankStart'
        RowsBuilt      = Get-Count $counts 'RowsBuilt'
        Layouts        = Get-Count $counts 'Layout'
        ResizeRequests = Get-Count $counts 'ResizeRequest'
        ResizeWrites   = Get-Count $counts 'ResizeWrite'
        ResizeSkips    = Get-Count $counts 'ResizeSkip'
        Renders        = Get-Count $counts 'RenderEnd'
        IconBatches    = Get-Count $counts 'IconBatch'
        Scrolls        = Get-Count $counts 'Scroll'
    }
    $perInteraction = [ordered]@{}
    foreach ($key in $workCounts.Keys) {
        if ($interactions -gt 0) {
            $perInteraction[$key] = [Math]::Round([double]$workCounts[$key] / [double]$interactions, 4)
        } else {
            $perInteraction[$key] = 0
        }
    }

    $name = Get-PropertyValue $MetadataRecord 'Name' $null
    if ([string]::IsNullOrWhiteSpace([string]$name)) {
        $name = [IO.Path]::GetFileNameWithoutExtension($TracePath)
    }
    $geometry = Get-PropertyValue $MetadataRecord 'GeometrySummary' $null
    $idle = Get-PropertyValue $MetadataRecord 'IdleSummary' $null

    $trial = [ordered]@{
        Name                = [string]$name
        TraceFile           = $TracePath
        EventCount          = $trace.EventCount
        TotalLines          = $trace.TotalLines
        MalformedLines      = $trace.MalformedLines
        DroppedEvents       = $trace.DroppedEvents
        StartedAt           = Get-PropertyValue $MetadataRecord 'StartedAt' $null
        FinishedAt          = Get-PropertyValue $MetadataRecord 'FinishedAt' $null
        Counts              = [ordered]@{
            Hotkey     = Get-Count $counts 'Hotkey'
            Show       = Get-Count $counts 'Show'
            Hide       = Get-Count $counts 'Hide'
            QueryInput = $queries
            KeyInput   = $keys
            RankStart  = Get-Count $counts 'RankStart'
            RankEnd    = Get-Count $counts 'RankEnd'
            RowsBuilt  = Get-Count $counts 'RowsBuilt'
            Adopt      = Get-Count $counts 'Adopt'
            Layout     = Get-Count $counts 'Layout'
            ResizeRequest = Get-Count $counts 'ResizeRequest'
            ResizeWrite   = Get-Count $counts 'ResizeWrite'
            ResizeSkip    = Get-Count $counts 'ResizeSkip'
            RenderStart   = Get-Count $counts 'RenderStart'
            RenderEnd     = Get-Count $counts 'RenderEnd'
            Scroll        = Get-Count $counts 'Scroll'
            IconBatch     = Get-Count $counts 'IconBatch'
            StaleDrop     = Get-Count $counts 'StaleDrop'
            Activate      = Get-Count $counts 'Activate'
            Frame         = Get-Count $counts 'Frame'
        }
        Interactions        = $interactions
        InteractionDefinition = 'Input events = QueryInput + KeyInput marks (a typed character normally emits one QueryInput and may also emit one KeyInput).'
        Work                = $workCounts
        PerInteraction      = $perInteraction
        Metrics             = [ordered]@{
            QueryInputToRenderEnd = New-MetricSummary $queryToRender
            QueryInputToFrame     = New-MetricSummary $queryToFrame
            KeyInputToRenderEnd   = New-MetricSummary $keyToRender
            RankStartToRankEnd    = New-MetricSummary $rankDurations
            RenderStartToRenderEnd = New-MetricSummary $renderDurations
            ShowToFrame           = New-MetricSummary $showToFrame
        }
        Pairing             = [ordered]@{
            CoalescedQueryInputs    = $coalescedQueries
            UnmatchedQueryInputs    = $unmatchedQueries
            CoalescedKeyInputs      = $coalescedKeys
            UnmatchedKeyInputs      = $unmatchedKeys
            UnmatchedShowSamples    = $unmatchedShows
            UnmatchedRenderStarts   = $unmatchedRenderStarts
            UnmatchedRenderEnds     = $unmatchedRenderEnds
            UnmatchedRankStarts     = $unmatchedRankStarts
            UnmatchedRankEnds       = $unmatchedRankEnds
            UnpairedRendersForFrame = $unpairedRendersForFrame
            QueriesMissingFrame     = $queriesMissingFrame
            UnmatchedFrames         = $unmatchedFrames
        }
        SameSizeWrites      = $sameSizeWrites
        FrameGaps           = [ordered]@{
            Count               = $gapMetric.Count
            P50Ms               = $gapMetric.P50Ms
            P95Ms               = $gapMetric.P95Ms
            P99Ms               = $gapMetric.P99Ms
            MaxMs               = $gapMetric.MaxMs
            RefreshHz           = $ReportRefreshHz
            LongGapThresholdMs  = [Math]::Round($longThresholdMs, 3)
            LongGapCount        = $longGaps
            Longest             = $topGaps.ToArray()
        }
        GeometrySummary     = $geometry
        IdleSummary         = $idle
        Blocks              = Get-PropertyValue $MetadataRecord 'Blocks' @()
    }
    return $trial
}

function Read-MetadataRecords([string]$Path) {
    $full = [IO.Path]::GetFullPath($Path)
    if (Test-Path -LiteralPath $full -PathType Container) {
        $full = Join-Path $full 'trials.json'
    }
    if (-not (Test-Path -LiteralPath $full -PathType Leaf)) {
        throw "Metadata file not found: $full"
    }
    $root = [IO.File]::ReadAllText($full) | ConvertFrom-Json
    $directory = Split-Path -Parent $full
    $records = New-Object System.Collections.Generic.List[object]
    if ($null -ne (Get-PropertyValue $root 'Trials' $null)) {
        foreach ($item in @(Get-PropertyValue $root 'Trials' @())) {
            $records.Add([pscustomobject]@{ Metadata = $item; MetadataFile = $full; BaseDirectory = $directory })
        }
    } elseif ($root -is [array]) {
        foreach ($item in $root) {
            $records.Add([pscustomobject]@{ Metadata = $item; MetadataFile = $full; BaseDirectory = $directory })
        }
    } elseif ($null -ne (Get-PropertyValue $root 'Name' $null)) {
        $records.Add([pscustomobject]@{ Metadata = $root; MetadataFile = $full; BaseDirectory = $directory })
    } else {
        throw "Metadata file $full has no Trials array or trial record."
    }
    return [pscustomobject]@{ Path = $full; Directory = $directory; Records = $records.ToArray() }
}

function Resolve-TrialTracePath($Record, [string]$TracePath) {
    if (-not [string]::IsNullOrWhiteSpace($TracePath)) {
        if ([IO.Path]::IsPathRooted($TracePath)) { return $TracePath }
        return [IO.Path]::GetFullPath((Join-Path $Record.BaseDirectory $TracePath))
    }
    $recordTrace = Get-PropertyValue $Record.Metadata 'TraceFile' $null
    if ([string]::IsNullOrWhiteSpace([string]$recordTrace)) { return $null }
    if ([IO.Path]::IsPathRooted([string]$recordTrace)) { return [string]$recordTrace }
    return [IO.Path]::GetFullPath((Join-Path $Record.BaseDirectory ([string]$recordTrace)))
}

function New-SideFromMetadata([string]$Path) {
    $metadata = Read-MetadataRecords $Path
    $trials = New-Object System.Collections.Generic.List[object]
    foreach ($record in $metadata.Records) {
        $tracePath = Resolve-TrialTracePath $record $null
        if ([string]::IsNullOrWhiteSpace([string]$tracePath)) {
            throw "Trial metadata in $($metadata.Path) has no TraceFile."
        }
        $name = [string](Get-PropertyValue $record.Metadata 'Name' ([IO.Path]::GetFileNameWithoutExtension($tracePath)))
        $trials.Add([pscustomobject]@{
            Name = $name
            TraceFile = $tracePath
            Metadata = $record.Metadata
        })
    }
    return [pscustomobject]@{
        Label = [IO.Path]::GetFileName($metadata.Path)
        MetadataFile = $metadata.Path
        Trials = $trials.ToArray()
    }
}

function Expand-PathArguments([string[]]$Values) {
    $expanded = New-Object System.Collections.Generic.List[string]
    foreach ($entry in $Values) {
        if ([string]::IsNullOrWhiteSpace($entry)) { continue }
        $exists = $false
        try {
            $full = [IO.Path]::GetFullPath($entry)
            $exists = Test-Path -LiteralPath $full
        } catch {
            $exists = $false
        }
        if ($exists) {
            $expanded.Add($entry)
            continue
        }
        $parts = @($entry -split '[,;]')
        if ($parts.Count -le 1) {
            $expanded.Add($entry)
            continue
        }
        foreach ($part in $parts) {
            if (-not [string]::IsNullOrWhiteSpace($part)) { $expanded.Add($part.Trim()) }
        }
    }
    return $expanded.ToArray()
}

$Trace = @(Expand-PathArguments $Trace)
$Metadata = @(Expand-PathArguments $Metadata)
$sides = New-Object System.Collections.Generic.List[object]
if ($Trace.Count -eq 0) {
    if ($Metadata.Count -eq 0) {
        throw 'Provide -Trace <csv[,csv]> or -Metadata <trials.json[,trials.json]> (or directories containing trials.json).'
    }
    if ($Metadata.Count -gt 2) { throw 'At most two metadata inputs are supported.' }
    foreach ($entry in $Metadata) { $sides.Add((New-SideFromMetadata $entry)) }
} else {
    $metadataEntries = @($Metadata | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    $traceEntries = New-Object System.Collections.Generic.List[string]
    foreach ($entry in $Trace) {
        if ([string]::IsNullOrWhiteSpace($entry)) { continue }
        $full = [IO.Path]::GetFullPath($entry)
        $isContainer = Test-Path -LiteralPath $full -PathType Container
        $isJson = $full.EndsWith('.json', [StringComparison]::OrdinalIgnoreCase)
        if ($isContainer -or $isJson) {
            $sides.Add((New-SideFromMetadata $full))
        } else {
            $traceEntries.Add($full)
        }
    }
    if ($traceEntries.Count -gt 2) { throw 'At most two trace inputs are supported.' }
    for ($index = 0; $index -lt $traceEntries.Count; $index++) {
        $tracePath = $traceEntries[$index]
        if (-not (Test-Path -LiteralPath $tracePath -PathType Leaf)) {
            throw "Trace file not found: $tracePath"
        }
        $metadataRecord = $null
        $metadataFile = $null
        if ($metadataEntries.Count -gt 0) {
            $candidatePath = $null
            if ($metadataEntries.Count -eq 1) {
                $candidatePath = $metadataEntries[0]
            } elseif ($metadataEntries.Count -ge ($index + 1)) {
                $candidatePath = $metadataEntries[$index]
            }
            if ($null -ne $candidatePath) {
                $metadataInfo = Read-MetadataRecords $candidatePath
                $metadataFile = $metadataInfo.Path
                $matchedRecords = New-Object System.Collections.Generic.List[object]
                foreach ($record in $metadataInfo.Records) {
                    $recordTrace = Resolve-TrialTracePath $record $null
                    $recordBase = if ($recordTrace) { [IO.Path]::GetFileName($recordTrace) } else { '' }
                    $recordName = [string](Get-PropertyValue $record.Metadata 'Name' '')
                    if ($recordBase -ieq [IO.Path]::GetFileName($tracePath) -or $recordName -ieq [IO.Path]::GetFileNameWithoutExtension($tracePath)) {
                        $matchedRecords.Add([pscustomobject]@{ Name = $recordName; TraceFile = $recordTrace; Metadata = $record.Metadata; BaseDirectory = $record.BaseDirectory })
                    }
                }
                if ($matchedRecords.Count -eq 1) {
                    $selected = $matchedRecords[0]
                    $selectedName = [string]$selected.Name
                    if ([string]::IsNullOrWhiteSpace($selectedName)) { $selectedName = [IO.Path]::GetFileNameWithoutExtension($tracePath) }
                    $metadataRecord = [pscustomobject]@{
                        Name = $selectedName
                        TraceFile = $tracePath
                        Metadata = $selected.Metadata
                    }
                } elseif ($metadataInfo.Records.Count -eq 1) {
                    $only = $metadataInfo.Records[0]
                    $onlyName = [string](Get-PropertyValue $only.Metadata 'Name' ([IO.Path]::GetFileNameWithoutExtension($tracePath)))
                    $metadataRecord = [pscustomobject]@{
                        Name = $onlyName
                        TraceFile = $tracePath
                        Metadata = $only.Metadata
                    }
                } else {
                    throw "Trace '$tracePath' matches no unique trial in metadata '$($metadataInfo.Path)'; pass a metadata file/directory as -Trace or one matching metadata file."
                }
            }
        }
        if ($null -eq $metadataRecord) {
            $stem = [IO.Path]::GetFileNameWithoutExtension($tracePath)
            $metadataRecord = [pscustomobject]@{ Name = $stem; TraceFile = $tracePath; Metadata = $null }
        }
        $label = [string]$metadataRecord.Name
        $sides.Add([pscustomobject]@{
            Label = $label
            MetadataFile = $metadataFile
            Trials = @([pscustomobject]@{ Name = $metadataRecord.Name; TraceFile = $tracePath; Metadata = $metadataRecord.Metadata })
        })
    }
}

if ($sides.Count -lt 1 -or $sides.Count -gt 2) {
    throw "Expected one or two inputs; resolved $($sides.Count)."
}

$inputReports = New-Object System.Collections.Generic.List[object]
foreach ($side in $sides) {
    $trialReports = New-Object System.Collections.Generic.List[object]
    foreach ($trialDescriptor in $side.Trials) {
        if (-not (Test-Path -LiteralPath $trialDescriptor.TraceFile -PathType Leaf)) {
            throw "Trace file not found: $($trialDescriptor.TraceFile)"
        }
        $trialReports.Add((Analyze-Trace $trialDescriptor.TraceFile $trialDescriptor.Metadata $RefreshHz))
    }
    $inputReports.Add([ordered]@{
        Label = $side.Label
        MetadataFile = $side.MetadataFile
        Trials = $trialReports.ToArray()
    })
}

$metricKeys = @(
    'QueryInputToRenderEnd',
    'QueryInputToFrame',
    'KeyInputToRenderEnd',
    'RankStartToRankEnd',
    'RenderStartToRenderEnd',
    'ShowToFrame'
)

$comparison = New-Object System.Collections.Generic.List[object]
if ($inputReports.Count -eq 2) {
    $before = $inputReports[0]
    $after = $inputReports[1]
    $pairs = New-Object System.Collections.Generic.List[object]
    if ($before.Trials.Count -eq 1 -and $after.Trials.Count -eq 1) {
        $pairs.Add([pscustomobject]@{ Before = $before.Trials[0]; After = $after.Trials[0] })
    } else {
        foreach ($beforeTrial in $before.Trials) {
            $match = $null
            foreach ($afterTrial in $after.Trials) {
                if ($afterTrial.Name -ieq $beforeTrial.Name) { $match = $afterTrial; break }
            }
            if ($null -ne $match) {
                $pairs.Add([pscustomobject]@{ Before = $beforeTrial; After = $match })
            }
        }
        if ($pairs.Count -eq 0 -and $before.Trials.Count -gt 0 -and $after.Trials.Count -gt 0) {
            $pairs.Add([pscustomobject]@{ Before = $before.Trials[0]; After = $after.Trials[0] })
        }
    }
    foreach ($pair in $pairs) {
        $metricRows = New-Object System.Collections.Generic.List[object]
        foreach ($metricKey in $metricKeys) {
            $beforeMetric = $pair.Before.Metrics[$metricKey]
            $afterMetric = $pair.After.Metrics[$metricKey]
            foreach ($field in @('P50Ms', 'P95Ms', 'P99Ms', 'MaxMs')) {
                $beforeValue = $beforeMetric[$field]
                $afterValue = $afterMetric[$field]
                $delta = $null
                $deltaPercent = $null
                if ($null -ne $beforeValue -and $null -ne $afterValue) {
                    $delta = [Math]::Round([double]$afterValue - [double]$beforeValue, 3)
                    if ([double]$beforeValue -ne 0) {
                        $deltaPercent = [Math]::Round((([double]$afterValue - [double]$beforeValue) / [double]$beforeValue) * 100.0, 2)
                    }
                }
                $metricRows.Add([ordered]@{
                    Metric = "$metricKey.$field"
                    Before = $beforeValue
                    After = $afterValue
                    Delta = $delta
                    DeltaPercent = $deltaPercent
                })
            }
        }
        $countRows = New-Object System.Collections.Generic.List[object]
        foreach ($countKey in @('QueryInput', 'KeyInput', 'RenderEnd', 'Frame', 'RankStart', 'RowsBuilt', 'ResizeWrite', 'ResizeSkip')) {
            $beforeValue = $pair.Before.Counts[$countKey]
            $afterValue = $pair.After.Counts[$countKey]
            $countRows.Add([ordered]@{
                Metric = "Count.$countKey"
                Before = $beforeValue
                After = $afterValue
                Delta = $afterValue - $beforeValue
            })
        }
        $comparison.Add([ordered]@{
            Trial = $pair.Before.Name
            BeforeLabel = $before.Label
            AfterLabel = $after.Label
            BeforeTrace = $pair.Before.TraceFile
            AfterTrace = $pair.After.TraceFile
            Metrics = $metricRows.ToArray()
            Counts = $countRows.ToArray()
        })
    }
}

$pairingDescription = [ordered]@{
    QueryInputToRenderEnd = 'For each RenderEnd, the most recent QueryInput since the previous RenderEnd (or Hide) is paired; earlier pending QueryInputs are counted as CoalescedQueryInputs. A pending QueryInput with no RenderEnd before Hide/end is counted as UnmatchedQueryInputs (missing render) and yields no sample.'
    QueryInputToFrame = 'Each RenderEnd is queued in order; the next Frame event dequeues the oldest queued render. If that render had a paired QueryInput, Frame - QueryInput is recorded. Renders without a following Frame are counted as UnpairedRendersForFrame; renders carrying a query are counted as QueriesMissingFrame. Mark::Frame is a GPUI on_next_frame callback that ran, not proof that pixels were displayed.'
    KeyInputToRenderEnd = 'Same last-wins coalescing as QueryInputToRenderEnd for KeyInput marks: each RenderEnd pairs the most recent pending KeyInput; superseded KeyInputs are CoalescedKeyInputs and a trailing one is UnmatchedKeyInputs.'
    RankStartToRankEnd = 'Each RankEnd pairs the most recent unended RankStart; a new RankStart while one is pending counts UnmatchedRankStarts; RankEnd without RankStart counts UnmatchedRankEnds.'
    RenderStartToRenderEnd = 'Each RenderEnd pairs the most recent unended RenderStart; duplicates count UnmatchedRenderStarts; RenderEnd without RenderStart counts UnmatchedRenderEnds.'
    ShowToFrame = 'Each Show pairs with the first Frame event after it before the next Show/Hide; remaining Shows without a Frame count UnmatchedShowSamples.'
    Percentiles = 'Nearest-rank percentiles computed on raw nanosecond durations: sorted[ceil(p/100 * n) - 1], converted to milliseconds rounded to 3 decimals. Empty samples are null/n/a.'
    SameSizeWrites = 'Count of ResizeWrite events whose (a=physical width, b=physical height) equals the immediately previous ResizeWrite in the same trace file.'
    FrameGaps = 'Gaps between consecutive distinct Frame timestamps within one Show..Hide active session; duplicate timestamps at one frame are merged. Long gaps exceed two refresh intervals at the report RefreshHz. These are GPUI callback gaps, not measured display refresh gaps.'
    Idle = 'Hidden-idle trace events can only be observed at the next hide-triggered flush; windows-latency.ps1 reports hidden-buffered events before its flush probe Hotkey separately in IdleSummary.'
}

$caveats = @(
    'Mark::Frame is emitted by the on_next_frame callback registered during Palette::render; it proves only that GPUI delivered a frame callback, not that a frame was swapped, composited, scanned out, or visibly correct.',
    'Trace timestamps are process-monotonic perf::mark calls; they do not include presentation latency, input hardware latency, DWM composition, or display refresh.',
    'ResizeWrite records a SetWindowPos size write attempt, not the actual resulting physical bounds; use GeometrySummary/geometry CSVs from windows-latency.ps1 for sampled GetWindowRect changes.',
    'Trace coverage is bounded (131,072 events); overflow is reported as DroppedEvents and lost events can make pairing counts and gaps incomplete.',
    'SameSizeWrites only detects a ResizeWrite immediately repeating the previous ResizeWrite dimensions; a first write to an already-correct size is not counted.',
    'Frame gaps are only measured while a Show..Hide session is active and are callback gaps, not proof of missed display refreshes or presentation stalls.',
    'Empty or truncated traces produce zero samples/null percentiles and do not prove the application did no work.'
)

$now = (Get-Date).ToString('o')
$report = [ordered]@{
    Harness        = 'native/bench/latency-report.ps1'
    GeneratedAt    = $now
    RefreshHz      = $RefreshHz
    Pairing        = $pairingDescription
    Caveats        = $caveats
    Inputs         = $inputReports.ToArray()
    Comparison     = $comparison.ToArray()
}

$markdown = New-Object System.Collections.Generic.List[string]
function Add-MarkdownLine([string]$Line = '') { $script:markdown.Add($Line) }
Add-MarkdownLine '# Commandeer palette latency report'
Add-MarkdownLine ''
Add-MarkdownLine "Generated: $now"
Add-MarkdownLine "Refresh rate used for long frame-gap threshold: $(Format-Culture $RefreshHz '0.###') Hz"
Add-MarkdownLine ''
Add-MarkdownLine '## What these numbers mean and do not prove'
Add-MarkdownLine ''
Add-MarkdownLine '- Trace rows are `nanos,mark,a,b` from `commandeer_core::perf`; timestamps are one process-monotonic timebase in nanoseconds.'
Add-MarkdownLine '- **QueryInput -> RenderEnd**: each `RenderEnd` pairs the most recent `QueryInput` since the previous `RenderEnd` (last-wins coalescing). Earlier pending `QueryInput`s are counted as coalesced; a trailing one with no render is counted as an unmatched/missing render and produces no sample.'
Add-MarkdownLine '- **QueryInput -> Frame**: each `RenderEnd` is queued in order and the next `Frame` dequeues the oldest queued render; if that render had a paired `QueryInput`, `Frame - QueryInput` is recorded.'
Add-MarkdownLine '- **KeyInput -> RenderEnd**: same last-wins coalescing for `KeyInput` marks.'
Add-MarkdownLine '- **RankStart -> RankEnd** and **RenderStart -> RenderEnd**: each end pairs the most recent unended start; duplicates/missing ends are counted separately.'
Add-MarkdownLine '- **Show -> Frame**: each `Show` pairs the first `Frame` after it before the next `Show`/`Hide`.'
Add-MarkdownLine '- Percentiles use nearest rank on raw nanoseconds: `sorted[ceil(p/100 * n) - 1]`, then milliseconds rounded to 3 decimals. Empty samples print `n/a` and serialize as `null`.'
Add-MarkdownLine '- **Same-size writes**: `ResizeWrite` events whose `(a=width,b=height)` equal the immediately previous `ResizeWrite` in the same trace.'
Add-MarkdownLine '- **Frame gaps while active**: gaps between consecutive distinct `Frame` timestamps inside one `Show..Hide` session; long gaps exceed two intervals at the report refresh rate.'
Add-MarkdownLine '- **Limit**: `Mark::Frame` is a GPUI `Window::on_next_frame` callback (registered during palette render). It is **not** proof of displayed pixels, swap-chain presentation, compositor output, or visible correctness. Trace timestamps also omit hardware/input/presentation latency. `ResizeWrite` records a native write attempt, not the actual resulting bounds; use the geometry summary/CSV. Bounded trace capacity overflows appear as `DroppedEvents`; lost events can make pairing and gaps incomplete.'
Add-MarkdownLine ''

function Add-TrialMarkdown([string]$HeadingLevel, $Trial) {
    Add-MarkdownLine "$HeadingLevel $($Trial.Name)"
    Add-MarkdownLine ''
    Add-MarkdownLine "- Trace: ``$($Trial.TraceFile)``"
    if ($null -ne $Trial.StartedAt -or $null -ne $Trial.FinishedAt) {
        Add-MarkdownLine "- Timestamps: $($Trial.StartedAt) to $($Trial.FinishedAt)"
    }
    Add-MarkdownLine "- Events: $($Trial.EventCount) valid, $($Trial.DroppedEvents) dropped, $($Trial.MalformedLines) malformed lines"
    Add-MarkdownLine "- Interactions: $($Trial.Interactions) ($($Trial.InteractionDefinition))"
    Add-MarkdownLine ''
    Add-MarkdownLine '| Latency metric | Samples | p50 ms | p95 ms | p99 ms | max ms |'
    Add-MarkdownLine '| --- | ---: | ---: | ---: | ---: | ---: |'
    foreach ($metricKey in $metricKeys) {
        $metric = $Trial.Metrics[$metricKey]
        Add-MarkdownLine ("| {0} | {1} | {2} | {3} | {4} | {5} |" -f $metricKey, $metric.Count, (Format-NullableNumber $metric.P50Ms), (Format-NullableNumber $metric.P95Ms), (Format-NullableNumber $metric.P99Ms), (Format-NullableNumber $metric.MaxMs))
    }
    Add-MarkdownLine ''
    Add-MarkdownLine '| Work item | Count | Per interaction |'
    Add-MarkdownLine '| --- | ---: | ---: |'
    foreach ($workKey in $Trial.Work.Keys) {
        Add-MarkdownLine ("| {0} | {1} | {2} |" -f $workKey, $Trial.Work[$workKey], (Format-Culture ([double]$Trial.PerInteraction[$workKey]) '0.####'))
    }
    Add-MarkdownLine ''
    $pairing = $Trial.Pairing
    Add-MarkdownLine ("Pairing/missing: coalesced queries $($pairing.CoalescedQueryInputs), unmatched queries $($pairing.UnmatchedQueryInputs), coalesced keys $($pairing.CoalescedKeyInputs), unmatched keys $($pairing.UnmatchedKeyInputs), unmatched shows $($pairing.UnmatchedShowSamples), unmatched render starts $($pairing.UnmatchedRenderStarts), unmatched render ends $($pairing.UnmatchedRenderEnds), unmatched rank starts $($pairing.UnmatchedRankStarts), unmatched rank ends $($pairing.UnmatchedRankEnds), renders missing frame $($pairing.UnpairedRendersForFrame), queries missing frame $($pairing.QueriesMissingFrame), unmatched frames $($pairing.UnmatchedFrames).")
    Add-MarkdownLine ''
    Add-MarkdownLine ("Same-size writes: $($Trial.SameSizeWrites). Dropped events: $($Trial.DroppedEvents). Frame gaps while active: count $($Trial.FrameGaps.Count), p50 $(Format-NullableNumber $Trial.FrameGaps.P50Ms) ms, p95 $(Format-NullableNumber $Trial.FrameGaps.P95Ms) ms, p99 $(Format-NullableNumber $Trial.FrameGaps.P99Ms) ms, max $(Format-NullableNumber $Trial.FrameGaps.MaxMs) ms, long gaps (> $(Format-Culture ([double]$Trial.FrameGaps.LongGapThresholdMs)) ms): $($Trial.FrameGaps.LongGapCount).")
    if ($null -ne $Trial.GeometrySummary) {
        $geometry = $Trial.GeometrySummary
        Add-MarkdownLine ''
        Add-MarkdownLine ("Geometry sampler: " + (($geometry.PSObject.Properties | ForEach-Object { "$($_.Name)=$($_.Value)" }) -join ', '))
    }
    if ($null -ne $Trial.IdleSummary) {
        $idle = $Trial.IdleSummary
        Add-MarkdownLine ''
        Add-MarkdownLine ("Idle: " + (($idle.PSObject.Properties | ForEach-Object { "$($_.Name)=$($_.Value)" }) -join ', '))
    }
    Add-MarkdownLine ''
}

foreach ($inputReport in $inputReports) {
    Add-MarkdownLine "## Input: $($inputReport.Label)"
    Add-MarkdownLine ''
    if ($inputReport.MetadataFile) { Add-MarkdownLine "- Metadata: ``$($inputReport.MetadataFile)``"; Add-MarkdownLine '' }
    foreach ($trial in $inputReport.Trials) {
        Add-TrialMarkdown '###' $trial
    }
}

if ($comparison.Count -gt 0) {
    Add-MarkdownLine '## Before/after comparison'
    Add-MarkdownLine ''
    foreach ($entry in $comparison) {
        Add-MarkdownLine "### $($entry.Trial) ($($entry.BeforeLabel) -> $($entry.AfterLabel))"
        Add-MarkdownLine ''
        Add-MarkdownLine '| Metric | Before | After | Delta | Delta % |'
        Add-MarkdownLine '| --- | ---: | ---: | ---: | ---: |'
        foreach ($row in $entry.Metrics) {
            Add-MarkdownLine ("| {0} | {1} | {2} | {3} | {4} |" -f $row.Metric, (Format-NullableNumber $row.Before), (Format-NullableNumber $row.After), (Format-NullableNumber $row.Delta), (Format-NullableNumber $row.DeltaPercent))
        }
        Add-MarkdownLine ''
        Add-MarkdownLine '| Count | Before | After | Delta |'
        Add-MarkdownLine '| --- | ---: | ---: | ---: |'
        foreach ($row in $entry.Counts) {
            Add-MarkdownLine ("| {0} | {1} | {2} | {3} |" -f $row.Metric, $row.Before, $row.After, $row.Delta)
        }
        Add-MarkdownLine ''
    }
}

if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    $firstTrace = $inputReports[0].Trials[0].TraceFile
    $OutputDirectory = Split-Path -Parent $firstTrace
    if ([string]::IsNullOrWhiteSpace($OutputDirectory)) { $OutputDirectory = (Get-Location).Path }
}
$outputPath = [IO.Path]::GetFullPath($OutputDirectory)
New-Item -ItemType Directory -Path $outputPath -Force | Out-Null
$jsonPath = Join-Path $outputPath 'latency-report.json'
$markdownPath = Join-Path $outputPath 'latency-report.md'
$markdownText = ($markdown -join "`n") + "`n"
Write-JsonFile $jsonPath $report
Write-Utf8 $markdownPath $markdownText
if (-not $Quiet) {
    Write-Output $markdownText
} else {
    Write-Output "Wrote $jsonPath"
    Write-Output "Wrote $markdownPath"
}
