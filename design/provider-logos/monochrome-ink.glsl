precision highp float;

/** @resolution */
uniform vec2 resolution;
uniform sampler2D artwork;
/** @color */
uniform vec4 ink;

void main() {
  float alpha = texture2D(artwork, gl_FragCoord.xy / resolution).a * ink.a;
  gl_FragColor = vec4(ink.rgb * alpha, alpha);
}
