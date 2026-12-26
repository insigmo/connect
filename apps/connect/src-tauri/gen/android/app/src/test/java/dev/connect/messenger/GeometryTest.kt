package dev.connect.messenger

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class GeometryTest {
  @Test
  fun linesAreCountedOnTheShorterSide() {
    assertEquals(PictureSize(1080, 1920), pictureSize(1080, true))
    assertEquals(PictureSize(1280, 720), pictureSize(720, false))
    for (lines in listOf(180, 360, 540, 720, 1080)) {
      val size = pictureSize(lines, true)
      assertTrue(size.width % 2 == 0 && size.height % 2 == 0)
    }
  }

  @Test
  fun aPhoneIsTurnedOnlyWhenItIsClear() {
    assertEquals(0, heldAngle(50, 0))
    assertEquals(90, heldAngle(70, 0))
    assertEquals(90, heldAngle(40, 90))
    assertEquals(0, heldAngle(20, 90))
    assertEquals(0, heldAngle(350, 0))
    assertEquals(0, heldAngle(330, 270))
    assertEquals(270, heldAngle(290, 0))
  }

  @Test
  fun theTwoCamerasTurnInOppositeDirections() {
    assertEquals(0, turnFor(0, true))
    assertEquals(0, turnFor(0, false))
    assertEquals(90, turnFor(90, true))
    assertEquals(270, turnFor(90, false))
    assertEquals(180, turnFor(180, false))
  }

  @Test
  fun aPictureCoversAnotherShapeUndistorted() {
    assertEquals(Pair(1f, 1f), cover(0.5f, 0.5f))
    // A tall picture in a less tall view loses at the top and the bottom.
    assertEquals(Pair(1f, 1.5f), cover(0.5f, 0.75f))
    assertEquals(Pair(2f, 1f), cover(1f, 0.5f))
  }

  @Test
  fun aWidePictureIsShownWhole() {
    val tall = shownSize(PictureSize(1080, 1920), 1000, 1700)
    assertTrue(tall.width >= 1000 && tall.height >= 1700)
    assertEquals(PictureSize(1000, 563), shownSize(PictureSize(1920, 1080), 1000, 1700))
    assertEquals(PictureSize(10, 20), shownSize(PictureSize(0, 0), 10, 20))
  }

  @Test
  fun thePacerLeavesOutPictures() {
    fun kept(camera: Int, wanted: Int): Int {
      val pacer = Pacer()
      return (0 until camera * 10).count { n ->
        val jitter = if (n % 3 == 0) 2_000_000L else 0L
        pacer.isDue(n * 1_000_000_000L / camera + jitter, wanted)
      }
    }
    assertEquals(300, kept(30, 30))
    assertEquals(150, kept(30, 15))
    assertEquals(300, kept(60, 30))
    assertEquals(300, kept(30, 60))
  }

  @Test
  fun theCameraMayPause() {
    val pacer = Pacer()
    assertTrue(pacer.isDue(0, 30))
    assertTrue(pacer.isDue(5_000_000_000, 30))
    // What was missed is not made up for.
    assertEquals(false, pacer.isDue(5_010_000_000, 30))
  }

  @Test
  fun aHeadsetIsPreferredToTheEarpiece() {
    val phone = setOf(Route.EARPIECE, Route.SPEAKER)
    assertEquals(Route.EARPIECE, chooseRoute(phone, false))
    assertEquals(Route.SPEAKER, chooseRoute(phone, true))
    assertEquals(Route.WIRED, chooseRoute(phone + Route.WIRED, false))
    assertEquals(Route.BLUETOOTH, chooseRoute(phone + Route.WIRED + Route.BLUETOOTH, false))
    assertEquals(Route.SPEAKER, chooseRoute(phone + Route.BLUETOOTH, true))
    assertEquals(Route.SPEAKER, chooseRoute(setOf(Route.SPEAKER), false))
  }
}
