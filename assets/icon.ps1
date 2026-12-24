# Draws assets\buscador.ico: a white magnifying glass on blue, in every size.
Add-Type -AssemblyName System.Drawing
$images = foreach ($n in 16, 20, 24, 32, 40, 48, 64, 128, 256) {
  $b = [Drawing.Bitmap]::new($n, $n); $g = [Drawing.Graphics]::FromImage($b)
  $g.SmoothingMode = 'AntiAlias'; $g.PixelOffsetMode = 'HighQuality'
  $r = $n * 0.45; $p = [Drawing.Drawing2D.GraphicsPath]::new(); $e = $n - $r
  $p.AddArc(0, 0, $r, $r, 180, 90); $p.AddArc($e, 0, $r, $r, 270, 90)
  $p.AddArc($e, $e, $r, $r, 0, 90); $p.AddArc(0, $e, $r, $r, 90, 90); $p.CloseFigure()
  $top = [Drawing.Color]::FromArgb(74, 163, 255); $low = [Drawing.Color]::FromArgb(0, 92, 230)
  $g.FillPath([Drawing.Drawing2D.LinearGradientBrush]::new([Drawing.RectangleF]::new(0, -1, $n, $n + 2), $top, $low, 90), $p)
  $w = [Drawing.Pen]::new([Drawing.Color]::White, [math]::Max(1.6, $n * 0.095))
  $w.StartCap = 'Round'; $w.EndCap = 'Round'
  $g.DrawEllipse($w, [single]($n * 0.22), [single]($n * 0.22), [single]($n * 0.38), [single]($n * 0.38))
  $g.DrawLine($w, [single]($n * 0.555), [single]($n * 0.555), [single]($n * 0.76), [single]($n * 0.76))
  $m = [IO.MemoryStream]::new(); $b.Save($m, 'Png'); , @($n, $m.ToArray())
}
$out = [IO.MemoryStream]::new(); $w = [IO.BinaryWriter]::new($out)
$w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$images.Count); $at = 6 + 16 * $images.Count
foreach ($i in $images) {
  $s = [byte]($i[0] % 256); $w.Write($s); $w.Write($s); $w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]32)
  $w.Write([uint32]$i[1].Length); $w.Write([uint32]$at); $at += $i[1].Length
}
foreach ($i in $images) { $w.Write([byte[]]$i[1]) }
[IO.File]::WriteAllBytes("$PSScriptRoot\buscador.ico", $out.ToArray())
