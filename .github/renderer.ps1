# Lets the tests on GitHub's Windows machines, which have no graphics card, draw with
# Microsoft's current software renderer. The one that comes with Windows (d3d10warp.dll
# 10.0.26100) writes past the end of its own memory when it builds the step that heals.
#
# Without anything behind it, this fetches the renderer and has cargo start every test
# through this file. With a program behind it, it puts the renderer next to that and runs it.
$folder = "$env:RUNNER_TEMP\renderer"
$library = "$folder\build\native\bin\x64\d3d10warp.dll"

if ($args.Count -eq 0) {
    $ErrorActionPreference = 'Stop'
    $version = '1.0.23'
    $sum = '700769c2beeea43561f0a0e4337532fbd712be37db8a005ab72f17823f34f3f5'
    $from = 'https://api.nuget.org/v3-flatcontainer/microsoft.direct3d.warp'
    Invoke-WebRequest "$from/$version/microsoft.direct3d.warp.$version.nupkg" -OutFile "$folder.zip"
    if ((Get-FileHash "$folder.zip" -Algorithm SHA256).Hash -ne $sum) {
        throw 'This is not the renderer that was tried.'
    }
    Expand-Archive "$folder.zip" $folder
    $start = "pwsh -NoProfile -File $PSCommandPath"
    "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER=$start" >> $env:GITHUB_ENV
    exit 0
}

$program, $rest = $args
Copy-Item $library (Split-Path $program)
& $program @rest
exit $LASTEXITCODE
