precision highp float;

/** @resolution */
uniform vec2 resolution;
/** @time */
uniform float elapsed;
/** @color
 * @label Refresh icon color
 */
uniform vec4 ink;

float segmentDistance(vec2 point, vec2 start, vec2 end) {
  vec2 edge = end - start;
  float t = clamp(dot(point - start, edge) / dot(edge, edge), 0.0, 1.0);
  return length(point - start - t * edge);
}

// One circular sweep, its tangent, and the two sides of its arrowhead.
float arrowDistance(vec2 p) {
  const vec2 left = vec2(-9.0, 0.0);
  const vec2 tangent = vec2(6.364, 6.364);
  const vec2 tip = vec2(9.0, 3.728);
  float arc = p.y >= 0.0 && p.y >= p.x
    ? abs(length(p) - 9.0)
    : min(length(p - left), length(p - tangent));
  float shaft = segmentDistance(p, tangent, tip);
  float head = min(segmentDistance(p, tip, tip + vec2(0.0, 5.0)),
                   segmentDistance(p, tip, tip - vec2(5.0, 0.0)));
  return min(arc, min(shaft, head));
}

void main() {
  vec2 p = (gl_FragCoord.xy / resolution - 0.5) * 27.5;
  float angle = 6.283185307 * fract(elapsed);
  float c = cos(angle);
  float s = sin(angle);
  p = mat2(c, s, -s, c) * p;
  float distanceToStroke = min(arrowDistance(p), arrowDistance(-p));
  float feather = 0.5 * 27.5 / resolution.y;
  float alpha = ink.a * (1.0 - smoothstep(1.15 - feather, 1.15 + feather, distanceToStroke));
  gl_FragColor = vec4(ink.rgb * alpha, alpha);
}
