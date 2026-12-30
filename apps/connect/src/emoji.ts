// The emoji that a computer offers. A phone has them on its keyboard.

const split = (text: string) => text.trim().split(/\s+/);

export type EmojiGroup = 'faces' | 'hands' | 'hearts' | 'nature' | 'food' | 'things' | 'signs';

export const EMOJI: Record<EmojiGroup, string[]> = {
  faces: split(`
    😀 😃 😄 😁 😆 😅 🤣 😂 🙂 😉 😊 😇 🥰 😍 🤩 😘 😗 😚 😋 😛 😜 🤪 😝 🤗 🤭 🤫 🤔 🫡 🤐 🤨 😐 😑 😶 😏 😒 🙄 😬 😌 😔 😪 😴
    😷 🤒 🤕 🤢 🤮 🤧 🥵 🥶 🥴 😵 🤯 🤠 🥳 😎 🤓 🧐 😕 🫤 😟 🙁 😮 😯 😲 😳 🥺 🥹 😦 😧 😨 😰 😥 😢 😭 😱 😖 😣 😞 😓 😩 😫
    🥱 😤 😡 😠 🤬 😈 💀 💩 🤡 👻 👽 🤖 😺 😸 😹 😻 😿 🙈 🙉 🙊`),
  hands: split(`
    👍 👎 👌 🤌 🤏 ✌️ 🤞 🫰 🤟 🤘 🤙 👈 👉 👆 👇 ☝️ 👋 🤚 ✋ 🖖 👊 ✊ 🤛 🤜 👏 🙌 🫶 👐 🤲 🤝 🙏 ✍️ 💪 👀 👂 👃 🧠 👅 👄
    🤷 🤦 🙋 🙅 🙆 💁 🙇 💃 🕺 🏃 🚶 👶 👧 👦 👩 👨 👵 👴 👪`),
  hearts: split('❤️ 🧡 💛 💚 💙 💜 🖤 🤍 🤎 💔 ❤️‍🔥 💕 💞 💓 💗 💖 💘 💝 💋 💯 💥 💫 💦 💨 🔥 ✨ ⭐ 🌟 🎉 🎊 🎈 🎁 🎂 🏆 🥇'),
  nature: split(`
    🐶 🐱 🐭 🐹 🐰 🦊 🐻 🐼 🐨 🐯 🦁 🐮 🐷 🐸 🐵 🐔 🐧 🐦 🦆 🦉 🐺 🐴 🦄 🐝 🦋 🐌 🐞 🐢 🐍 🐙 🐟 🐬 🐳 🦈 🐘 🦔
    🌸 🌹 🌻 🌷 🌱 🌲 🌳 🍀 🍁 🍄 🌍 🌙 ☀️ ⛅ 🌧️ ⛈️ ❄️ ⛄ 🌈 🌊`),
  food: split(`
    🍏 🍎 🍐 🍊 🍋 🍌 🍉 🍇 🍓 🫐 🍒 🍑 🥭 🍍 🥝 🍅 🥑 🥦 🥒 🌽 🥕 🥔 🍞 🥐 🧀 🥚 🍳 🥞 🥓 🍗 🍖 🌭 🍔 🍟 🍕 🥪 🌮 🥗 🍝 🍜
    🍲 🍣 🥟 🍤 🍚 🍦 🍩 🍪 🍰 🍫 🍬 🍯 ☕ 🍵 🥛 🧃 🍺 🍷 🥂 🍾`),
  things: split(`
    ⚽ 🏀 🏐 🎾 🏓 🎯 🎮 🎲 🎸 🎹 🎻 🎤 🎧 🎬 📷 📱 💻 ⌨️ 🖨️ 💡 🔦 🔋 🔌 📚 📖 ✏️ 📝 📎 📌 📅 📦 ✉️ 🔑 🔒 🔨 🛠️ 💊 🧹 🛒 💰 💳
    🚗 🚕 🚌 🚲 🛵 🚆 ✈️ 🚀 ⛵ 🏠 🏢 🏥 🏫 🏖️ ⛺ 🗺️ ⏰ ⏳ 👓 👕 👗 👟 🎒 ☂️`),
  signs: split('✅ ❌ ❗ ❓ ⚠️ 🚫 ➕ ➖ ➡️ ⬅️ ⬆️ ⬇️ 🔄 🔔 🔕 🎵 💬 💤 🆗 🆘 🔴 🟠 🟡 🟢 🔵 🟣 ⚫ ⚪ 🏁 🏳️'),
};
