// WyeArgument: the argument of a window that takes none but the self-test's JSON object (README.md, "Self-test").
import QtQml

QtObject {
    /**
     * Reads a surface's argument.
     *
     * @param {string} surface The window's name, for the log.
     * @param {string} text The argument.
     * @returns {object} The JSON object, or an empty one for any other text.
     */
    function parse(surface: string, text: string): var {
        if (!text.startsWith("{")) {
            return {};
        }
        try {
            return JSON.parse(text);
        } catch (error) {
            console.warn(surface + ": the argument is not JSON:", error);
            return {};
        }
    }
}
