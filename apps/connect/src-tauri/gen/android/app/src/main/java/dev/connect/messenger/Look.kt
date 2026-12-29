package dev.connect.messenger

import android.content.Context
import androidx.core.content.edit

/** The shapes and colours that the user has chosen in the interface, for what Android draws. */
enum class Look(val style: Int, val background: Int, val bar: Int, val chatBar: Int) {
  POSTER(R.style.Theme_connect_app, R.color.background, R.color.bar, R.color.bar_chat),
  MARSHMALLOW(
    R.style.Theme_connect_app_Marshmallow,
    R.color.marshmallow_background,
    R.color.marshmallow_bar,
    R.color.marshmallow_bar,
  );

  companion object {
    private const val NAME = "look"

    /** The page knows it only after it has loaded, and the bars are drawn before that. */
    private fun kept(context: Context) = context.getSharedPreferences(NAME, Context.MODE_PRIVATE)

    fun of(context: Context): Look = if (kept(context).getString(NAME, null) == "marshmallow") MARSHMALLOW else POSTER

    fun keep(context: Context, name: String) = kept(context).edit { putString(NAME, name) }
  }
}
