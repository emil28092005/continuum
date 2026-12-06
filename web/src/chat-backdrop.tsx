import { useEffect, useRef } from "react";

const vertexSource = `
attribute vec2 position;
varying vec2 uv;
void main() {
  uv = position * .5 + .5;
  gl_Position = vec4(position, 0.0, 1.0);
}
`;

const fragmentSource = `
precision mediump float;
varying vec2 uv;
uniform float phase;

float ribbon(float offset, float width) {
  return 1.0 - smoothstep(0.0, width, abs(offset));
}

void main() {
  float x = uv.x;
  float center = .64 + (x - .5) * .19
    + .12 * sin(4.7 * x - phase) + .045 * sin(8.3 * x + 2.0 * phase);
  float band = uv.y - center;
  float halo = ribbon(band - .035, .25);
  float core = ribbon(band, .05);
  float fringe = ribbon(band + .062 + .024 * sin(8.0 * x + phase), .09);
  float fade = smoothstep(0.0, .23, x) * (1.0 - smoothstep(.75, 1.0, x));
  float blend = smoothstep(.15, .85, x + .11 * sin(phase));
  vec3 color = mix(vec3(.53, .38, .76), vec3(.25, .57, .58), blend);
  gl_FragColor = vec4(color, fade * (.17 * halo + .085 * core + .04 * fringe));
}
`;

function createProgram(gl: WebGLRenderingContext) {
  const program = gl.createProgram();
  if (!program) return;
  for (const [type, source] of [[gl.VERTEX_SHADER, vertexSource], [gl.FRAGMENT_SHADER, fragmentSource]] as const) {
    const shader = gl.createShader(type);
    if (!shader) {
      gl.deleteProgram(program);
      return;
    }
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    const compiled = gl.getShaderParameter(shader, gl.COMPILE_STATUS);
    if (compiled) gl.attachShader(program, shader);
    gl.deleteShader(shader);
    if (!compiled) {
      gl.deleteProgram(program);
      return;
    }
  }
  gl.linkProgram(program);
  if (gl.getProgramParameter(program, gl.LINK_STATUS)) return program;
  gl.deleteProgram(program);
}

function animateBackdrop(canvas: HTMLCanvasElement) {
  const gl = canvas.getContext("webgl", {
    alpha: true, antialias: false, depth: false, premultipliedAlpha: false, powerPreference: "low-power",
  });
  if (!gl) return;
  const program = createProgram(gl);
  if (!program) return;
  const vertices = gl.createBuffer();
  if (!vertices) {
    gl.deleteProgram(program);
    return;
  }

  gl.useProgram(program);
  gl.bindBuffer(gl.ARRAY_BUFFER, vertices);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
  const position = gl.getAttribLocation(program, "position");
  gl.enableVertexAttribArray(position);
  gl.vertexAttribPointer(position, 2, gl.FLOAT, false, 0, 0);
  const phase = gl.getUniformLocation(program, "phase");

  let frame = 0;
  let visible = false;
  let lastDraw = -Infinity;
  const start = performance.now();
  const cycleDuration = 40_000;

  const resize = new ResizeObserver(([entry]) => {
    const { width, height } = entry.contentRect;
    // A soft gradient needs only a fraction of the display's pixels.
    const scale = Math.min(.46, 560 / Math.max(width, height));
    const columns = Math.max(1, Math.round(width * scale));
    const rows = Math.max(1, Math.round(height * scale));
    if (canvas.width !== columns) canvas.width = columns;
    if (canvas.height !== rows) canvas.height = rows;
    gl.viewport(0, 0, columns, rows);
  });

  const draw = (now: number) => {
    if (now - lastDraw >= 1000 / 24) {
      gl.uniform1f(phase, ((now - start) % cycleDuration) / cycleDuration * 2 * Math.PI);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
      lastDraw = now;
    }
    frame = requestAnimationFrame(draw);
  };

  const syncAnimation = () => {
    cancelAnimationFrame(frame);
    if (visible && !document.hidden && !gl.isContextLost()) frame = requestAnimationFrame(draw);
  };

  const intersection = new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    syncAnimation();
  });
  resize.observe(canvas);
  intersection.observe(canvas);
  document.addEventListener("visibilitychange", syncAnimation);
  canvas.addEventListener("webglcontextlost", syncAnimation);

  return () => {
    cancelAnimationFrame(frame);
    resize.disconnect();
    intersection.disconnect();
    document.removeEventListener("visibilitychange", syncAnimation);
    canvas.removeEventListener("webglcontextlost", syncAnimation);
    gl.useProgram(null);
    gl.deleteBuffer(vertices);
    gl.deleteProgram(program);
  };
}

export function ChatBackdrop({ filled }: { filled: boolean }) {
  const canvasRef = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const motion = window.matchMedia("(prefers-reduced-motion: reduce)");
    let dispose: (() => void) | undefined;
    const syncMotion = () => {
      dispose?.();
      dispose = motion.matches ? undefined : animateBackdrop(canvas);
    };
    syncMotion();
    motion.addEventListener("change", syncMotion);
    return () => {
      motion.removeEventListener("change", syncMotion);
      dispose?.();
    };
  }, []);

  return <div className="chat-backdrop" data-filled={filled || undefined} aria-hidden="true">
    <canvas ref={canvasRef} />
  </div>;
}
