package dev.connect.messenger

import android.graphics.SurfaceTexture
import android.opengl.EGL14
import android.opengl.EGLConfig
import android.opengl.EGLExt
import android.opengl.EGLSurface
import android.opengl.GLES11Ext
import android.opengl.GLES20
import android.opengl.Matrix
import android.view.Surface
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Draws the picture of the camera on several surfaces with the graphics chip. All
 * functions belong to the thread that created it.
 */
internal class Painter {
  /** A surface to draw on. */
  class Canvas(internal val surface: EGLSurface, val width: Int, val height: Int)

  private val display = EGL14.eglGetDisplay(EGL14.EGL_DEFAULT_DISPLAY)
  private val config: EGLConfig
  private val context: android.opengl.EGLContext
  /** The context needs one while there is nothing to draw on. */
  private val nowhere: EGLSurface
  private val program: Int
  private val texture: Int
  /** The camera draws here. */
  val camera: SurfaceTexture

  private val fromCamera = FloatArray(16)
  private val placed = FloatArray(16)

  init {
    val version = IntArray(2)
    check(EGL14.eglInitialize(display, version, 0, version, 1)) { "no graphics" }
    val wanted = intArrayOf(
      EGL14.EGL_RED_SIZE, 8, EGL14.EGL_GREEN_SIZE, 8, EGL14.EGL_BLUE_SIZE, 8, EGL14.EGL_ALPHA_SIZE, 8,
      EGL14.EGL_RENDERABLE_TYPE, EGL14.EGL_OPENGL_ES2_BIT,
      EGL14.EGL_SURFACE_TYPE, EGL14.EGL_WINDOW_BIT or EGL14.EGL_PBUFFER_BIT,
      EGLExt.EGL_RECORDABLE_ANDROID, 1,
      EGL14.EGL_NONE,
    )
    val configs = arrayOfNulls<EGLConfig>(1)
    EGL14.eglChooseConfig(display, wanted, 0, configs, 0, 1, IntArray(1), 0)
    config = checkNotNull(configs[0]) { "no graphics for an encoder" }
    val second = intArrayOf(EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, EGL14.EGL_NONE)
    context = EGL14.eglCreateContext(display, config, EGL14.EGL_NO_CONTEXT, second, 0)
    val tiny = intArrayOf(EGL14.EGL_WIDTH, 1, EGL14.EGL_HEIGHT, 1, EGL14.EGL_NONE)
    nowhere = EGL14.eglCreatePbufferSurface(display, config, tiny, 0)
    check(EGL14.eglMakeCurrent(display, nowhere, nowhere, context)) { "no graphics context" }

    program = link()
    val textures = IntArray(1)
    GLES20.glGenTextures(1, textures, 0)
    texture = textures[0]
    GLES20.glBindTexture(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, texture)
    for ((name, value) in listOf(
      GLES20.GL_TEXTURE_MIN_FILTER to GLES20.GL_LINEAR,
      GLES20.GL_TEXTURE_MAG_FILTER to GLES20.GL_LINEAR,
      GLES20.GL_TEXTURE_WRAP_S to GLES20.GL_CLAMP_TO_EDGE,
      GLES20.GL_TEXTURE_WRAP_T to GLES20.GL_CLAMP_TO_EDGE,
    )) GLES20.glTexParameteri(GLES11Ext.GL_TEXTURE_EXTERNAL_OES, name, value)
    camera = SurfaceTexture(texture)
  }

  /** `null` if the surface has gone already. */
  fun canvas(surface: Surface, width: Int, height: Int): Canvas? {
    val made = try {
      EGL14.eglCreateWindowSurface(display, config, surface, intArrayOf(EGL14.EGL_NONE), 0)
    } catch (_: IllegalArgumentException) {
      null
    }
    return made?.takeIf { it != EGL14.EGL_NO_SURFACE }?.let { Canvas(it, width, height) }
  }

  fun forget(canvas: Canvas) {
    EGL14.eglMakeCurrent(display, nowhere, nowhere, context)
    EGL14.eglDestroySurface(display, canvas.surface)
  }

  /** Takes the newest picture of the camera and returns when it was captured. */
  fun nextPicture(): Long {
    EGL14.eglMakeCurrent(display, nowhere, nowhere, context)
    camera.updateTexImage()
    camera.getTransformMatrix(fromCamera)
    return camera.timestamp
  }

  /**
   * Draws the picture so that it covers the canvas. `aspect` is its width divided
   * by its height before it is turned by `turn` degrees against the clock.
   */
  fun draw(canvas: Canvas, aspect: Float, turn: Int, isMirrored: Boolean, timeNs: Long?): Boolean {
    if (!EGL14.eglMakeCurrent(display, canvas.surface, canvas.surface, context)) return false
    // Waiting for the screen would hold up the camera.
    EGL14.eglSwapInterval(display, 0)
    GLES20.glViewport(0, 0, canvas.width, canvas.height)

    val turned = if (turn % 180 == 0) aspect else 1 / aspect
    val (x, y) = cover(turned, canvas.width.toFloat() / canvas.height)
    Matrix.setIdentityM(placed, 0)
    Matrix.scaleM(placed, 0, x, y, 1f)
    Matrix.rotateM(placed, 0, turn.toFloat(), 0f, 0f, 1f)
    if (isMirrored) Matrix.scaleM(placed, 0, -1f, 1f, 1f)

    GLES20.glUseProgram(program)
    GLES20.glUniformMatrix4fv(GLES20.glGetUniformLocation(program, "placed"), 1, false, placed, 0)
    GLES20.glUniformMatrix4fv(GLES20.glGetUniformLocation(program, "fromCamera"), 1, false, fromCamera, 0)
    val corner = GLES20.glGetAttribLocation(program, "corner")
    GLES20.glEnableVertexAttribArray(corner)
    GLES20.glVertexAttribPointer(corner, 2, GLES20.GL_FLOAT, false, 0, CORNERS)
    GLES20.glDrawArrays(GLES20.GL_TRIANGLE_STRIP, 0, 4)

    if (timeNs != null) EGLExt.eglPresentationTimeANDROID(display, canvas.surface, timeNs)
    return EGL14.eglSwapBuffers(display, canvas.surface)
  }

  fun close() {
    camera.release()
    EGL14.eglMakeCurrent(display, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_SURFACE, EGL14.EGL_NO_CONTEXT)
    EGL14.eglDestroySurface(display, nowhere)
    EGL14.eglDestroyContext(display, context)
    EGL14.eglReleaseThread()
    // The display is shared with the rest of the app and stays initialised.
  }

  private fun link(): Int {
    val program = GLES20.glCreateProgram()
    for ((kind, source) in listOf(GLES20.GL_VERTEX_SHADER to PLACE, GLES20.GL_FRAGMENT_SHADER to COLOUR)) {
      val shader = GLES20.glCreateShader(kind)
      GLES20.glShaderSource(shader, source)
      GLES20.glCompileShader(shader)
      GLES20.glAttachShader(program, shader)
    }
    GLES20.glLinkProgram(program)
    val linked = IntArray(1)
    GLES20.glGetProgramiv(program, GLES20.GL_LINK_STATUS, linked, 0)
    check(linked[0] != 0) { GLES20.glGetProgramInfoLog(program) }
    return program
  }

  private companion object {
    val CORNERS: java.nio.FloatBuffer = ByteBuffer.allocateDirect(32)
      .order(ByteOrder.nativeOrder())
      .asFloatBuffer()
      .apply {
        put(floatArrayOf(-1f, -1f, 1f, -1f, -1f, 1f, 1f, 1f))
        position(0)
      }

    const val PLACE = """
      uniform mat4 placed;
      uniform mat4 fromCamera;
      attribute vec2 corner;
      varying vec2 place;
      void main() {
        gl_Position = placed * vec4(corner, 0.0, 1.0);
        place = (fromCamera * vec4(corner * 0.5 + 0.5, 0.0, 1.0)).xy;
      }"""
    const val COLOUR = """
      #extension GL_OES_EGL_image_external : require
      precision mediump float;
      uniform samplerExternalOES camera;
      varying vec2 place;
      void main() { gl_FragColor = texture2D(camera, place); }"""
  }
}
