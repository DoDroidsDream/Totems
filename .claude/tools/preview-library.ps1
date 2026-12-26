# The preview's own library (drive-preview.ps1 calls this): made-up sounds in every common format, some with covers,
# long names and other scripts, and two playlists of them. Made once (a few seconds); the playlists anew each run.
# [Liam] A preview never reads his drives, so nothing here comes from them.
param([string]$Data = 'F:\Dev_storage\Totems\target\preview\data', [switch]$Keep)
$ErrorActionPreference = 'Stop'
$lib = Join-Path $Data 'library'
$done = Join-Path $lib '.made-1'
if (-not (Test-Path -LiteralPath $done)) {
  New-Item -ItemType Directory -Force $lib | Out-Null
  $cover = Join-Path $lib 'cover.png'
  ffmpeg -v error -y -f lavfi -i 'testsrc2=s=600x600' -frames:v 1 $cover
  $long = 'A very long file name that goes on well past the end of its column, take 12, close microphone, second session, 96 kHz master'
  # name, seconds, ffmpeg source, with a cover
  $files = @(
    @('Drums\Kick 01.wav', 0.4, "aevalsrc='0.9*sin(2*PI*60*t)*exp(-9*t)'", 0), @('Drums\Snare tight.flac', 0.3, "anoisesrc=a=0.5", 0),
    @('Drums\Hat (closed).ogg', 0.12, "anoisesrc=a=0.2:c=violet", 0), @('Music\Slow swell.mp3', 95, "aevalsrc='0.7*sin(2*PI*220*t)*abs(sin(0.2*t))'", 1),
    @('Music\Two tones.flac', 40, "aevalsrc='0.5*sin(2*PI*330*t)|0.5*sin(2*PI*440*t)*abs(sin(t))'", 1), @('Music\Pulse.m4a', 30, "aevalsrc='0.8*sin(2*PI*110*t)*gt(sin(4*t),0)'", 1),
    @("Music\$long.wav", 12, "aevalsrc='0.6*sin(2*PI*180*t)*abs(sin(2*t))'", 0), @("Drums\$long.mp3", 3, "anoisesrc=a=0.3:c=pink", 0),
    @('Other scripts\太鼓 どん.wav', 1, "aevalsrc='0.9*sin(2*PI*80*t)*exp(-4*t)'", 0), @('Other scripts\Колокол.mp3', 4, "aevalsrc='0.6*sin(2*PI*523*t)*exp(-t)'", 0),
    @('Other scripts\C♯ minor.wav', 2, "aevalsrc='0.5*sin(2*PI*277*t)'", 0), @('Quiet\Room tone.wav', 20, "anoisesrc=a=0.005:c=brown", 0)
  )
  1..60 | ForEach-Object { $files += , @(("Many\Footstep gravel {0:00}.wav" -f $_), 0.5, "anoisesrc=a=0.4:s=$_", 0) }
  $n = 0
  foreach ($f in $files) {
    $to = Join-Path $lib $f[0]; New-Item -ItemType Directory -Force (Split-Path $to) | Out-Null
    $a = @('-v', 'error', '-y', '-f', 'lavfi', '-i', $f[2])
    if ($f[3]) { $a += '-i', $cover, '-map', '0:a', '-map', '1:v', '-c:v', 'png', '-disposition:v', 'attached_pic' }
    $a += '-t', "$($f[1])", '-ar', '48000', $to
    ffmpeg @a
    if ($LASTEXITCODE) { throw "ffmpeg: $to" }
    $n++
  }
  Remove-Item $cover; New-Item -ItemType File $done | Out-Null
  "library made: $n sounds in $lib"
}
$lists = Join-Path $Data 'Playlists'
if (-not $Keep -or -not (Test-Path $lists)) {
  New-Item -ItemType Directory -Force $lists | Out-Null
  Get-ChildItem $lists -Filter *.m3u8 | Remove-Item
  $all = @(Get-ChildItem $lib -Recurse -File | Where-Object Name -ne '.made-1' | ForEach-Object FullName)
  Set-Content (Join-Path $lists 'Music.m3u8') (@('#EXTM3U') + ($all -match '\\Music\\')) -Encoding utf8NoBOM
  Set-Content (Join-Path $lists 'Everything.m3u8') (@('#EXTM3U') + $all) -Encoding utf8NoBOM
}
