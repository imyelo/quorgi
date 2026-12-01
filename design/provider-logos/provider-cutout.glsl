precision highp float;

/** @resolution */
uniform vec2 resolution;
uniform sampler2D artwork;
/** @label Pen nib */
uniform float penNib;

void main() {
  vec2 uv = gl_FragCoord.xy / resolution;
  vec2 sourceUV = (uv - 0.5) * (penNib > 0.5 ? 0.69 : 0.84) + 0.5;
  vec4 pixel = texture2D(artwork, sourceUV);
  vec2 p = vec2(sourceUV.x, 1.0 - sourceUV.y) * 64.0;
  float coverage;
  if (penNib > 0.5) {
    float side = abs(p.x - 32.0);
    float edge = min(16.0 - side, min(p.y - 13.0, 52.0 - p.y - side));
    coverage = smoothstep(-0.5, 0.5, edge);
  } else {
    float blue = pixel.b - min(pixel.r, pixel.g);
    float center = step(20.0, p.x) * step(p.x, 44.0) * step(23.0, p.y) * step(p.y, 42.0);
    coverage = max(center, smoothstep(0.02, 0.19, blue));
  }
  gl_FragColor = pixel * coverage;
}
